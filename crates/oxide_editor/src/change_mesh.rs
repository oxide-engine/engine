//! Change Mesh: the selected objects show another mesh and stay the same
//! objects. The submenu of the Outliner and of the viewport, and the target of
//! `entity.change_mesh`; the change itself is made by the game
//! (`oxide_runtime::change_mesh`).

use crate::brp::{EntityRow, entity_label};
use crate::icons::EntityIcon;
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use anyhow::{Result, bail};
use gpui::{App, Context, SharedString, Window};
use gpui_component::menu::PopupMenu;
use oxide_project::AssetKind;
use oxide_protocol::editing::{ChangedMeshes, MeshTarget, Primitive};
use serde_json::Value;

/// How many other selected objects the menu lists.
const OTHERS: usize = 6;

/// The mesh of an object that Change Mesh can replace: a shape or a model.
fn mesh_icon(row: &EntityRow) -> Option<EntityIcon> {
    row.kinds
        .iter()
        .copied()
        .find(|kind| matches!(kind, EntityIcon::Cube | EntityIcon::Sphere | EntityIcon::Plane | EntityIcon::Cylinder | EntityIcon::Capsule | EntityIcon::Scene))
}

fn shown(primitive: Primitive) -> (EntityIcon, SharedString) {
    match primitive {
        Primitive::Cube => (EntityIcon::Cube, tr("Cube")),
        Primitive::Sphere => (EntityIcon::Sphere, tr("Sphere")),
        Primitive::Plane => (EntityIcon::Plane, tr("Plane")),
        Primitive::Cylinder => (EntityIcon::Cylinder, tr("Cylinder")),
        Primitive::Capsule => (EntityIcon::Capsule, tr("Capsule")),
    }
}

/// The model selected in the Content Browser.
fn selected_model(cx: &App) -> Option<String> {
    let project = ProjectState::global(cx).read(cx);
    let path = project.selected.as_deref()?;
    let record = project.current.as_ref()?.record(path)?;
    (record.kind == AssetKind::Gltf).then(|| path.to_owned())
}

/// The objects of the selection with a mesh, except the one that was clicked:
/// each can give its mesh to the rest.
fn others(rows: &[EntityRow], selection: &[u64], clicked: u64) -> Vec<(u64, SharedString, EntityIcon)> {
    selection
        .iter()
        .filter(|id| **id != clicked)
        .filter_map(|id| rows.iter().find(|row| row.id == *id))
        .filter_map(|row| Some((row.id, row.name.clone().unwrap_or_else(|| entity_label(row.id)).into(), mesh_icon(row)?)))
        .take(OTHERS)
        .collect()
}

/// Whether something in the selection has a mesh to change.
pub fn available(cx: &App) -> bool {
    let session = Session::global(cx).read(cx);
    session.entities.iter().any(|row| session.selection.contains(&row.id) && mesh_icon(row).is_some())
}

/// Adds "Change Mesh ▸" to the menu of `clicked`, for the whole selection.
pub fn submenu(menu: PopupMenu, clicked: u64, window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
    if !available(cx) {
        return menu;
    }
    let icon = crate::icons::component("change-mesh");
    menu.submenu_with_icon(Some(icon), tr("Change Mesh"), window, cx, move |mut menu, _, cx| {
        let entry = |icon: &str, label: SharedString, tip: Option<SharedString>, target: MeshTarget| {
            crate::context_menu::item(icon, label, tip).on_click(move |_, _, cx| {
                let target = target.clone();
                Session::global(cx).update(cx, |session, cx| {
                    let entities = session.selection.clone();
                    session.change_mesh(entities, target, cx);
                });
            })
        };
        for primitive in Primitive::ALL {
            let (icon, name) = shown(primitive);
            menu = menu.item(entry(icon.svg_name(), name, None, MeshTarget::Primitive(primitive)));
        }
        menu = menu.separator().label(tr("Selected in the Content Browser"));
        menu = match selected_model(cx) {
            Some(path) => {
                let name = crate::asset_picker::display_name(&path).to_owned();
                menu.item(entry("scene", name.into(), Some(path.clone().into()), MeshTarget::Model(path)))
            }
            None => menu.item(crate::context_menu::item("scene", tr("Select a model there first"), None).disabled(true)),
        };
        let session = Session::global(cx).read(cx);
        let others = others(&session.entities, &session.selection, clicked);
        if !others.is_empty() {
            menu = menu.separator().label(tr("Same mesh as"));
            for (id, name, icon) in others {
                let tip = trf("The other selected objects take the mesh of {name}", &[("name", &name)]);
                menu = menu.item(entry(icon.svg_name(), name, Some(tip.into()), MeshTarget::Entity(id)));
            }
        }
        menu
    })
}

/// `to` of `entity.change_mesh`: a primitive, a model of the Content or an entity.
pub fn target(to: Option<&Value>) -> Result<MeshTarget> {
    match to {
        Some(Value::Number(id)) if id.is_u64() => Ok(MeshTarget::Entity(id.as_u64().expect("checked"))),
        Some(Value::String(text)) => Ok(Primitive::from_key(text).map_or_else(|| MeshTarget::Model(text.clone()), MeshTarget::Primitive)),
        _ => bail!("\"to\" must be one of {:?}, the path of a model or the id of an entity", Primitive::ALL.map(Primitive::key)),
    }
}

/// The undo step of a change, if anything changed.
pub fn undo_step(changed: ChangedMeshes) -> Option<crate::undo::Command> {
    use crate::undo::{Command, Edit};
    let label = tr("Change Mesh").to_string();
    let commands: Vec<Command> = changed
        .changes
        .into_iter()
        .filter_map(|change| {
            let (entity, component) = (change.entity, change.component);
            Some(match (change.before, change.after) {
                (Some(before), Some(after)) => Command::Write(Edit { label: label.clone(), entity, component, path: String::new(), before, after }),
                (None, Some(value)) => Command::AddComponent { entity, component, value },
                (Some(value), None) => Command::RemoveComponent { entity, component, value },
                (None, None) => return None,
            })
        })
        .collect();
    (!commands.is_empty()).then_some(Command::Batch { label, commands })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_protocol::editing::ComponentChange;
    use serde_json::json;

    fn row(id: u64, kinds: Vec<EntityIcon>) -> EntityRow {
        EntityRow { id, name: Some(format!("Object {id}")), parent: None, kinds, script: None, actor: None, folder: None, away: false }
    }

    #[test]
    fn the_other_objects_with_a_mesh_are_offered() {
        let rows = [row(1, vec![EntityIcon::Cube]), row(2, vec![EntityIcon::PointLight]), row(3, vec![EntityIcon::Scene]), row(4, vec![EntityIcon::Sphere])];
        let ids = |clicked| others(&rows, &[1, 2, 3], clicked).into_iter().map(|(id, ..)| id).collect::<Vec<_>>();
        assert_eq!(ids(1), [3], "not the clicked one, a light or what is not selected");
        assert_eq!(ids(3), [1]);
    }

    #[test]
    fn targets_from_the_control_api() {
        assert_eq!(target(Some(&json!("sphere"))).unwrap(), MeshTarget::Primitive(Primitive::Sphere));
        assert_eq!(target(Some(&json!("props/chair.glb"))).unwrap(), MeshTarget::Model("props/chair.glb".into()));
        assert_eq!(target(Some(&json!(42))).unwrap(), MeshTarget::Entity(42));
        assert!(target(None).is_err() && target(Some(&json!(-1))).is_err());
    }

    #[test]
    fn a_change_is_one_undo_step() {
        use crate::undo::Command;
        let change = |component: &str, before: Option<Value>, after: Option<Value>| ComponentChange { entity: 1, component: component.into(), before, after };
        let changed = ChangedMeshes {
            changes: vec![change("Shape", Some(json!(1)), None), change("AssetInstance", None, Some(json!(2))), change("Collider", Some(json!(3)), Some(json!(4)))],
        };
        let Some(Command::Batch { commands, .. }) = undo_step(changed) else { panic!("one step") };
        assert!(matches!(commands[..], [Command::RemoveComponent { .. }, Command::AddComponent { .. }, Command::Write(_)]));
        assert!(undo_step(ChangedMeshes::default()).is_none(), "nothing changed");
    }
}
