//! The vertex colours in the control API (`paint.*`): the same operations as the Vertex
//! Paint panel, for the CLI and agents. Every change goes into the undo history.

use crate::control::{Step, client};
use crate::panels::Panels;
use crate::session::Session;
use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_protocol::ComponentEdit;
use oxide_protocol::editor_control::methods;
use oxide_protocol::paint::{self, ClearPaint, CopyPaint, FillPaint, PaintBrush, PaintView, StrokePaint};
use serde::Serialize;
use serde_json::{Value, json};

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    method.starts_with("paint.").then(|| run(method, params, cx))
}

fn run(method: &str, params: &Value, cx: &mut App) -> Result<Step> {
    let client = client(cx)?;
    let edit = |method: &'static str, request: Value| {
        let client = client.clone();
        Step::Finish {
            work: Box::new(move || client.call(method, Some(request))),
            finish: Box::new(|value, cx| {
                let edits: Vec<ComponentEdit> = serde_json::from_value(value)?;
                // The colours are long and written for the undo: the answer says what changed.
                let answer = json!({ "changed": edits.iter().map(|edit| edit.entity).collect::<Vec<_>>() });
                Session::global(cx).update(cx, |session, cx| session.record_component_edits(edits, cx));
                Ok(answer)
            }),
        }
    };
    Ok(match method {
        methods::PAINT_STATE => Step::Offload { work: Box::new(move || client.call(paint::methods::STATE, None)), after: None },
        methods::PAINT_TOOL => {
            let panel = cx.global::<Panels>().vertex_paint.clone();
            let (current, tool) = panel.read_with(cx, |panel, _| (panel.brush().clone(), panel.tool()));
            let brush = patched(&current, params)?;
            let active = params.get("active").map_or(Some(tool.brush.is_some()), Value::as_bool).context("`active` must be true or false")?;
            let view: Option<PaintView> = match params.get("view") {
                None => tool.view,
                Some(view) if view == "materials" => None,
                Some(view) => serde_json::from_value(view.clone()).context("`view`: materials, colors, red, green, blue or alpha")?,
            };
            let answer = json!({ "active": active, "view": view, "brush": brush });
            panel.update(cx, |panel, cx| panel.choose(brush, active, view, cx));
            Step::Done(answer)
        }
        methods::PAINT_STROKE => {
            let points = params.get("points").cloned().context("`points`: [[x, y, z], …], in meters")?;
            let mut request = StrokePaint {
                entity: *entities(params, "entity", cx)?.last().context("select an object, or give its `entity`")?,
                brush: patched(&PaintBrush::default(), params)?,
                points: serde_json::from_value(points).context("`points`: [[x, y, z], …], in meters")?,
                seconds: 0.5,
            };
            if let Some(seconds) = params.get("seconds") {
                request.seconds = seconds.as_f64().context("`seconds` must be a number")? as f32;
            }
            edit(paint::methods::STROKE, serde_json::to_value(request)?)
        }
        methods::PAINT_FILL => {
            let color = params.get("color").context("`color`: [r, g, b, a], from 0 to 1")?;
            let brush = patched(&PaintBrush { channels: [true; 4], ..Default::default() }, &json!({ "color": color, "channels": params.get("channels").cloned().unwrap_or(json!([true, true, true, true])) }))?;
            let request = FillPaint { entities: some(params, cx)?, color: brush.color, channels: brush.channels };
            edit(paint::methods::FILL, serde_json::to_value(request)?)
        }
        methods::PAINT_COPY => {
            let from = params.get("from").and_then(Value::as_u64).context("`from`: the entity to take the colors from")?;
            let to = some(params, cx)?;
            edit(paint::methods::COPY, serde_json::to_value(CopyPaint { from, to })?)
        }
        methods::PAINT_CLEAR => {
            let request = ClearPaint { entities: some(params, cx)? };
            edit(paint::methods::CLEAR, serde_json::to_value(request)?)
        }
        other => bail!("unknown method {other}"),
    })
}

/// The brush with the fields given in `params`. A colour of three numbers keeps the alpha.
fn patched(brush: &PaintBrush, params: &Value) -> Result<PaintBrush> {
    fn give<T: Serialize>(value: T) -> Value {
        serde_json::to_value(value).unwrap_or_default()
    }
    let mut fields = give(brush);
    for (key, value) in params.as_object().into_iter().flatten() {
        let Some(slot) = fields.get_mut(key) else { continue };
        *slot = value.clone();
        if let (Some(three), true) = (value.as_array().filter(|list| list.len() == 3), key.contains("color")) {
            let alpha = if key == "color" { brush.color[3] } else { brush.erase_color[3] };
            *slot = give([three[0].clone(), three[1].clone(), three[2].clone(), json!(alpha)]);
        }
    }
    serde_json::from_value(fields).context("color, erase_color: [r, g, b, a]; channels: [bool; 4]; radius, strength, falloff: numbers; erase, back_faces: bool")
}

/// `entity`, `entities`, or the selection.
fn entities(params: &Value, one: &str, cx: &App) -> Result<Vec<u64>> {
    if let Some(entity) = params.get(one) {
        return Ok(vec![entity.as_u64().with_context(|| format!("`{one}` must be the number of an entity"))?]);
    }
    match params.get("entities") {
        Some(list) => serde_json::from_value(list.clone()).context("`entities` must be a list of entities"),
        None => Ok(Session::global(cx).read(cx).selection.iter().copied().collect()),
    }
}

fn some(params: &Value, cx: &App) -> Result<Vec<u64>> {
    let found = entities(params, "entity", cx)?;
    if found.is_empty() {
        bail!("select an object, or give its `entity`");
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_brush_changes_only_in_what_is_said() {
        let brush = patched(&PaintBrush::default(), &json!({ "color": [0.0, 1.0, 0.0], "radius": 2, "entity": 7 })).unwrap();
        assert_eq!(brush, PaintBrush { color: [0.0, 1.0, 0.0, 1.0], radius: 2.0, ..Default::default() });
        assert!(patched(&brush, &json!({ "channels": [true] })).is_err());
        assert!(patched(&brush, &json!({ "color": "red" })).is_err());
    }
}
