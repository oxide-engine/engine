//! `oxide.ui.*` BRP methods (names and parameters in `oxide_protocol::ui`).

use bevy::prelude::*;
use bevy::remote::BrpResult;
use bevy::ui_widgets::Activate;
use oxide_protocol::ui::{UiLanguage, UiNavigate, UiOpen, UiPick, UiPreview, UiPickResult, UiTreeQuery, UiWidgetRef, format_widget_path, methods, parse_widget_path};
use oxide_remote::{OxideRemotePlugin, internal_error, invalid_params, parse_params};
use serde_json::{Value, json};

use crate::assets::StringTableAsset;
use crate::locale::{Localization, language_name};
use crate::root::{UiRoot, UiRootState, UiScreen, UiWidget, active_screen, widget_at, widgets_with_id};
use crate::settings::GameSettings;

pub fn register_methods(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::UI_ROOTS, roots)
        .with_method(methods::UI_TREE, tree)
        .with_method(methods::UI_PREVIEW, preview)
        .with_method(methods::UI_PICK, pick)
        .with_method(methods::UI_POLL, poll)
        .with_method(methods::UI_LANGUAGE, language)
        .with_method(methods::UI_OPEN, open)
        .with_method(methods::UI_CLOSE, close)
        .with_method(methods::UI_CLICK, click)
        .with_method(methods::UI_NAVIGATE, navigate)
        .with_method(methods::UI_SETTINGS, settings)
}

fn optional<T: serde::de::DeserializeOwned + Default>(params: Option<Value>) -> Result<T, bevy::remote::BrpError> {
    match params {
        None | Some(Value::Null) => Ok(T::default()),
        params => parse_params(params),
    }
}

fn to_json<T: serde::Serialize>(value: &T) -> BrpResult {
    serde_json::to_value(value).map_err(|err| internal_error(err.to_string()))
}

fn roots(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let active = active_screen(world);
    let mut query = world.query::<(Entity, &UiRoot, &UiRootState, Option<&UiScreen>, Has<crate::root::UiCovered>)>();
    let rows: Vec<Value> = query
        .iter(world)
        .map(|(entity, root, state, screen, covered)| {
            json!({
                "entity": entity.to_bits(),
                "document": root.document,
                "layer": root.layer,
                "visible": root.visible,
                "screen": screen.is_some(),
                "covered": covered,
                "active": Some(entity) == active,
                "built": state.tree.is_some(),
                "focusable": state.focusable,
                "error": state.error,
                "language": state.language,
                "preview": state.override_document.is_some(),
            })
        })
        .collect();
    let localization = world.resource::<Localization>();
    Ok(json!({
        "roots": rows,
        "language": localization.language,
        "languages": localization.languages(),
        "ui_scale": world.resource::<UiScale>().0,
        "focus": world.resource::<crate::UiFocus>().entity.map(Entity::to_bits),
    }))
}

fn find_root(world: &mut World, query: &UiTreeQuery) -> Option<Entity> {
    if let Some(bits) = query.root {
        return Entity::try_from_bits(bits);
    }
    if let Some(path) = &query.path {
        let mut roots = world.query::<(Entity, &UiRoot)>();
        return roots.iter(world).find(|(_, r)| r.document == *path).map(|(e, _)| e);
    }
    world.resource::<crate::preview::UiPreviewState>().root.or_else(|| active_screen(world))
}

fn tree(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let query: UiTreeQuery = optional(params)?;
    let root = find_root(world, &query).ok_or_else(|| invalid_params("no UI root"))?;
    let focus = world.resource::<crate::UiFocus>().entity;
    let mut widgets = world.query::<(Entity, &UiWidget, Option<&ComputedNode>, Option<&UiGlobalTransform>, Option<&InheritedVisibility>)>();
    let mut rows: Vec<(Vec<usize>, Option<String>, Value)> = widgets
        .iter(world)
        .filter(|(_, w, ..)| w.root == root)
        .map(|(entity, w, node, transform, visible)| {
            let rect = node.zip(transform).map(|(n, t)| {
                let min = t.translation - n.size * 0.5;
                [min.x, min.y, n.size.x, n.size.y]
            });
            (
                w.path.clone(),
                w.item.clone(),
                json!({
                    "entity": entity.to_bits(),
                    "path": format_widget_path(&w.path),
                    "id": w.id,
                    "kind": w.kind.class(),
                    "item": w.item,
                    "rect": rect,
                    "visible": visible.is_some_and(|v| v.get()),
                    "focused": Some(entity) == focus,
                }),
            )
        })
        .collect();
    rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut out = Vec::new();
    for (_, _, mut row) in rows {
        let entity = Entity::try_from_bits(row["entity"].as_u64().unwrap_or_default());
        if let Some(value) = entity.and_then(|e| crate::widgets::current_value(world, e)) {
            row["value"] = json!(value.to_text());
        }
        out.push(row);
    }
    let state = world.get::<UiRootState>(root);
    Ok(json!({ "root": root.to_bits(), "error": state.and_then(|s| s.error.clone()), "widgets": out }))
}

fn preview(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: UiPreview = optional(params)?;
    crate::preview::apply(world, request);
    to_json(&crate::preview::poll_peek(world))
}

fn pick(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: UiPick = parse_params(params)?;
    let found = crate::preview::pick(world, Vec2::new(request.x, request.y));
    to_json(&UiPickResult { widget: found.as_ref().map(|(p, _)| format_widget_path(p)), id: found.map(|(_, id)| id) })
}

fn poll(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    to_json(&crate::preview::poll(world))
}

fn language(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: UiLanguage = optional(params)?;
    if let Some(language) = request.language {
        if !world.resource::<Localization>().has_language(&language) {
            return Err(invalid_params(format!("no string table for language {language:?}")));
        }
        world.resource_mut::<GameSettings>().language = language;
    }
    let localization = world.resource::<Localization>().clone();
    let tables = world.resource::<Assets<StringTableAsset>>();
    let languages: Vec<Value> = localization
        .languages()
        .into_iter()
        .map(|code| json!({ "code": code, "name": language_name(&localization, tables, &code) }))
        .collect();
    Ok(json!({ "language": world.resource::<GameSettings>().language, "languages": languages }))
}

fn open(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: UiOpen = parse_params(params)?;
    let opener = active_screen(world);
    let screen = crate::actions::open_screen(world, opener, &request.path);
    Ok(json!({ "root": screen.to_bits() }))
}

fn close(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    let active = active_screen(world).ok_or_else(|| invalid_params("no open screen"))?;
    crate::actions::close_screen(world, active);
    Ok(json!({ "closed": active.to_bits() }))
}

fn resolve_widget(world: &mut World, request: &UiWidgetRef) -> Result<Entity, bevy::remote::BrpError> {
    if let Some(entity) = request.entity.and_then(Entity::try_from_bits) {
        return world.get::<UiWidget>(entity).map(|_| entity).ok_or_else(|| invalid_params("not a UI widget"));
    }
    let root = request.root.and_then(|b| Entity::try_from_bits(b)).or_else(|| active_screen(world));
    if let Some(id) = &request.id {
        return widgets_with_id(world, id, root).first().copied().ok_or_else(|| invalid_params(format!("no widget with id {id:?}")));
    }
    let path = request.widget.as_deref().and_then(parse_widget_path).ok_or_else(|| invalid_params("give `id` or `widget`"))?;
    let root = root.ok_or_else(|| invalid_params("no UI root"))?;
    widget_at(world, root, &path).ok_or_else(|| invalid_params("no widget at that path"))
}

fn click(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let request: UiWidgetRef = parse_params(params)?;
    let entity = resolve_widget(world, &request)?;
    world.resource_mut::<crate::UiFocus>().entity = Some(entity);
    let kind = world.get::<UiWidget>(entity).map(|w| w.kind.clone());
    match kind {
        Some(oxide_protocol::ui::WidgetKind::Toggle { .. }) => {
            let checked = world.get::<bevy::ui::Checked>(entity).is_some();
            world.trigger(bevy::ui_widgets::ValueChange { source: entity, value: !checked, is_final: true });
        }
        _ => world.trigger(Activate { entity }),
    }
    Ok(json!({ "clicked": entity.to_bits() }))
}

fn navigate(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let input: UiNavigate = serde_json::from_value(params.unwrap_or(Value::Null).get("input").cloned().unwrap_or(Value::Null))
        .map_err(|err| invalid_params(format!("{{\"input\": \"up\" | \"down\" | ...}}: {err}")))?;
    crate::nav::handle(world, input);
    Ok(json!({ "focus": world.resource::<crate::UiFocus>().entity.map(Entity::to_bits) }))
}

fn settings(In(params): In<Option<Value>>, world: &mut World) -> BrpResult {
    let params = params.unwrap_or(Value::Null);
    if let Some(change) = params.get("set") {
        let changed = crate::settings::with_changes(world.resource::<GameSettings>(), change).map_err(invalid_params)?;
        world.resource_mut::<GameSettings>().set_if_neq(changed);
    }
    if params.get("save").and_then(Value::as_bool) == Some(true) {
        world.write_message(crate::settings::SaveSettingsRequest);
    }
    let settings = world.resource::<GameSettings>().clone();
    let registry = world.resource::<AppTypeRegistry>().read();
    serde_json::to_value(bevy::reflect::serde::TypedReflectSerializer::new(&settings, &registry))
        .map_err(|err| internal_error(err.to_string()))
}
