//! The collision of a model in the editor: the shapes the import made, and
//! the changes to them (add, remove, make again). They are import settings,
//! so a reimport of the file keeps them. Import Settings, the Details of a
//! model and `mesh.collision.*` all go through here.

use crate::i18n::{tr, trf};
use crate::model_options::{self, Apply, ModelChange, mode_of};
use crate::project::{OpenProject, ProjectState};
use crate::{icons, ui};
use anyhow::{Context as _, Result, bail};
use gpui::{AnyElement, App, SharedString, div, prelude::*, px, rgb};
use oxide_project::collision::{AddedShape, CollisionAsset, CollisionGeometry, CollisionShape, SimpleShape, collision_path};
use oxide_project::{AssetKind, AssetRecord, GltfSettings};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// The shapes of a model as the last import left them. The files are named
/// after what is in them, so the last one read is kept until its name changes.
pub fn shapes(open: &OpenProject, model: &str) -> Arc<CollisionAsset> {
    thread_local! {
        static READ: RefCell<Option<(String, Arc<CollisionAsset>)>> = const { RefCell::new(None) };
    }
    let Some(entry) = open.manifest.entries.get(&collision_path(model)) else { return Arc::default() };
    let file = open.project.imported_dir().join(&entry.blob);
    let key = file.to_string_lossy().to_string();
    READ.with(|read| {
        let mut read = read.borrow_mut();
        match &*read {
            Some((name, asset)) if *name == key => asset.clone(),
            _ => {
                let Some(asset) = std::fs::read(&file).ok().and_then(|bytes| CollisionAsset::from_bytes(&bytes).ok()) else { return Arc::default() };
                let asset = Arc::new(asset);
                *read = Some((key, asset.clone()));
                asset
            }
        }
    })
}

/// A name no other shape has: `Box`, `Box 2`…
fn free_name(base: &str, taken: &[&str]) -> String {
    (1..)
        .map(|index| if index == 1 { base.to_owned() } else { format!("{base} {index}") })
        .find(|name| !taken.contains(&name.as_str()))
        .unwrap_or_else(|| base.to_owned())
}

/// Adds a shape; without a name it gets one of its own.
pub fn add(settings: &mut GltfSettings, mut shape: AddedShape, made: &CollisionAsset) -> Result<String> {
    let collision = settings.collision.get_or_insert_default();
    let taken: Vec<&str> = made.shapes.iter().map(|shape| shape.name.as_str()).chain(collision.added.iter().map(|shape| shape.name.as_str())).collect();
    if shape.name.is_empty() {
        shape.name = free_name(shape.shape.label(), &taken);
    } else if taken.contains(&shape.name.as_str()) {
        bail!("the model already has a collision shape called {:?}", shape.name);
    }
    let name = shape.name.clone();
    collision.added.push(shape);
    Ok(name)
}

/// Removes a shape: one added by hand is forgotten, one made from the model
/// is left out from now on.
pub fn remove(settings: &mut GltfSettings, name: &str, made: &CollisionAsset) -> Result<()> {
    let collision = settings.collision.get_or_insert_default();
    let before = collision.added.len();
    collision.added.retain(|shape| shape.name != name);
    if collision.added.len() < before {
        return Ok(());
    }
    if collision.removed.iter().any(|removed| removed == name) {
        return Ok(());
    }
    if !made.shapes.iter().any(|shape| shape.name == name && !shape.added) {
        let names: Vec<&str> = made.shapes.iter().map(|shape| shape.name.as_str()).collect();
        bail!("the model has no collision shape called {name:?}; it has: {}", if names.is_empty() { "none".to_owned() } else { names.join(", ") });
    }
    collision.removed.push(name.to_owned());
    Ok(())
}

/// Makes the shapes again from the model: the removed ones come back, those
/// added by hand stay.
pub fn regenerate(settings: &mut GltfSettings, change: &ModelChange) {
    change.apply(settings);
    if let Some(collision) = &mut settings.collision {
        collision.removed.clear();
    }
}

/// Changes the collision settings of a model and imports it again. `change`
/// works on a copy: if it fails nothing is written.
pub fn change<T>(path: &str, cx: &mut App, change: impl FnOnce(&mut GltfSettings, &CollisionAsset) -> Result<T>) -> Result<T> {
    let state = ProjectState::global(cx);
    let (mut settings, made) = {
        let s = state.read(cx);
        let open = s.current.as_ref().context("no project is open")?;
        let record = open.record(path).with_context(|| format!("no asset {path:?} in Content"))?;
        if record.kind != AssetKind::Gltf {
            bail!("{path} is not a model (glTF, GLB)");
        }
        // The registry, not the record: it also has the changes whose import is still running.
        let registry = oxide_project::AssetRegistry::load(&open.content_dir())?;
        let settings = registry.get(path).and_then(|meta| meta.gltf.clone()).unwrap_or_default();
        (settings, shapes(open, path))
    };
    let answer = change(&mut settings, &made)?;
    state.update(cx, |state, cx| state.update_settings(path, move |meta| meta.gltf = Some(settings), cx))?;
    Ok(answer)
}

/// `1.2 × 0.4 × 2 m`, or how many corners or triangles.
fn describe(shape: &CollisionShape) -> String {
    let size = |x: f32, y: f32, z: f32| format!("{:.2} × {:.2} × {:.2} m", x, y, z);
    match &shape.geometry {
        CollisionGeometry::Box { half: [x, y, z] } => size(x * 2., y * 2., z * 2.),
        CollisionGeometry::Sphere { radius } => trf("radius {radius} m", &[("radius", &format!("{radius:.2}"))]),
        CollisionGeometry::Capsule { half_height, radius } => {
            trf("radius {radius} m, height {height} m", &[("radius", &format!("{radius:.2}")), ("height", &format!("{:.2}", 2. * (half_height + radius)))])
        }
        CollisionGeometry::Hull { points } => trf("{count} corners", &[("count", &points.len())]),
        CollisionGeometry::Mesh { indices, .. } => trf("{count} triangles", &[("count", &indices.len())]),
    }
}

/// The collision of a model for the control API.
pub fn to_json(path: &str, cx: &App) -> Result<Value> {
    let s = ProjectState::global(cx).read(cx);
    let open = s.current.as_ref().context("no project is open")?;
    let record = open.record(path).with_context(|| format!("no asset {path:?} in Content"))?;
    if record.kind != AssetKind::Gltf {
        bail!("{path} is not a model (glTF, GLB)");
    }
    let registry = oxide_project::AssetRegistry::load(&open.content_dir())?;
    let settings = registry.get(path).and_then(|meta| meta.gltf.clone()).unwrap_or_default();
    let collision = settings.collision.clone().unwrap_or_default();
    let list: Vec<Value> = shapes(open, path)
        .shapes
        .iter()
        .map(|shape| {
            let mut value = json!({
                "name": shape.name,
                "shape": shape.geometry.key(),
                "position": shape.position,
                "rotation": shape.rotation,
                "added": shape.added,
            });
            match &shape.geometry {
                CollisionGeometry::Box { half } => value["size"] = json!(half.map(|half| half * 2.)),
                CollisionGeometry::Sphere { radius } => value["radius"] = json!(radius),
                CollisionGeometry::Capsule { half_height, radius } => {
                    value["radius"] = json!(radius);
                    value["height"] = json!(2. * (half_height + radius));
                }
                CollisionGeometry::Hull { points } => value["points"] = json!(points.len()),
                CollisionGeometry::Mesh { vertices, indices } => {
                    value["points"] = json!(vertices.len());
                    value["triangles"] = json!(indices.len());
                }
            }
            value
        })
        .collect();
    Ok(json!({
        "path": path,
        "collision": mode_of(&settings).key(),
        "max_hulls": collision.max_hulls(),
        "shapes": list,
        "added": collision.added,
        "removed": collision.removed,
        "importing": s.busy.is_some(),
        "shown": crate::model_viewer::collision_shown(cx),
    }))
}

/// Runs a change from a button; an error goes to a toast and the Output Log.
fn click<T>(path: &str, cx: &mut App, edit: impl FnOnce(&mut GltfSettings, &CollisionAsset) -> Result<T>) {
    let result = change(path, cx, edit).map(|_| ());
    crate::asset_actions::report(result, tr("Cannot change the collision"), cx);
}

/// The Collision section of Import Settings: how it is made, the shapes with
/// a bin next to each, the buttons to add one and to make them again.
pub fn section(open: &OpenProject, record: &AssetRecord, settings: &GltfSettings, apply: &Apply) -> AnyElement {
    let path = record.path.clone();
    let made = shapes(open, &path);
    let row = |label: SharedString, control: AnyElement| crate::panels::import_settings::row(label, control);
    let mut list = div().flex().flex_col().gap_1().flex_1().min_w(px(0.));
    if made.shapes.is_empty() {
        list = list.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(tr("None: nothing touches this model")));
    }
    for (index, shape) in made.shapes.iter().enumerate() {
        let (path, name) = (path.clone(), shape.name.clone());
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w(px(0.))
                .child(icons::icon("collision", 0x7ee08a, 12.))
                .child(div().text_xs().overflow_hidden().text_ellipsis().whitespace_nowrap().child(shape.name.clone()))
                .child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).whitespace_nowrap().child(describe(shape)))
                .child(div().flex_1())
                .child(
                    ui::tool_button(SharedString::from(format!("collision-remove-{index}")), tr("Remove"), false, move |_, _, cx| {
                        click(&path, cx, |settings, made| remove(settings, &name, made))
                    })
                    .tooltip(ui::tooltip(tr("Remove this shape; Regenerate brings back those made from the model"))),
                ),
        );
        // Hundreds of pieces would fill the panel.
        if index == 63 && made.shapes.len() > 64 {
            list = list.child(div().text_xs().text_color(rgb(ui::TEXT_DIM)).child(trf("… and {count} more", &[("count", &(made.shapes.len() - 64))])));
            break;
        }
    }
    let mut buttons = div().flex().flex_wrap().gap_1();
    for shape in SimpleShape::ALL {
        let path = path.clone();
        let (label, tip) = match shape {
            SimpleShape::Box => (tr("Add Box"), tr("Add a box as big as the model")),
            SimpleShape::Sphere => (tr("Add Sphere"), tr("Add a sphere as big as the model")),
            SimpleShape::Capsule => (tr("Add Capsule"), tr("Add a capsule as tall as the model")),
        };
        buttons = buttons.child(
            ui::tool_button(SharedString::from(format!("collision-add-{}", shape.key())), label, false, move |_, _, cx| {
                click(&path, cx, |settings, made| {
                    add(settings, AddedShape { name: String::new(), shape, position: None, rotation: None, size: None }, made)
                })
            })
            .tooltip(ui::tooltip(tip)),
        );
    }
    let regenerate_path = path.clone();
    buttons = buttons.child(
        ui::icon_button("collision-regenerate", "restart", Some(tr("Regenerate")), false, move |_, _, cx| {
            click(&regenerate_path, cx, |settings, _| {
                regenerate(settings, &ModelChange::default());
                Ok(())
            })
        })
        .tooltip(ui::tooltip(tr("Make the shapes again from the model: those you removed come back, those you added stay"))),
    );
    div()
        .flex()
        .flex_col()
        .child(crate::panels::import_settings::section(tr("Collision")))
        .children(model_options::collision_rows("settings", settings, apply).into_iter().map(|(label, control)| row(label, control)))
        .child(row(tr("Shapes"), list.into_any_element()))
        .child(row(SharedString::default(), buttons.into_any_element()))
        .child(
            div()
                .px_3()
                .text_xs()
                .text_color(rgb(ui::TEXT_DIM))
                .child(tr("The Collision button of the model view draws the shapes, Show > Colliders does it in the level. A Collider on the object in the level replaces all of this.")),
        )
        .into_any_element()
}

/// How a row of [`model_options`] changes the asset at `path`.
pub fn apply_to(path: String) -> Apply {
    Rc::new(move |edit, cx| {
        let path = path.clone();
        let state = ProjectState::global(cx);
        let result = state.update(cx, |state, cx| state.update_settings(&path, move |meta| edit(meta.gltf.get_or_insert_default()), cx));
        crate::asset_actions::report(result, tr("Cannot change the import settings"), cx);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxide_project::CollisionMode;

    fn made() -> CollisionAsset {
        let shape = |name: &str| CollisionShape {
            name: name.into(),
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            geometry: CollisionGeometry::Box { half: [1.; 3] },
            added: false,
        };
        CollisionAsset { shapes: vec![shape("Hull"), shape("Box")] }
    }

    fn shape(name: &str) -> AddedShape {
        AddedShape { name: name.into(), shape: SimpleShape::Box, position: None, rotation: None, size: None }
    }

    #[test]
    fn shapes_are_added_removed_and_made_again() {
        let mut settings = GltfSettings::for_new_model();
        // The names do not clash with the shapes of the model.
        assert_eq!(add(&mut settings, shape(""), &made()).unwrap(), "Box 2");
        assert!(add(&mut settings, shape("Hull"), &made()).is_err());
        remove(&mut settings, "Hull", &made()).unwrap();
        assert!(remove(&mut settings, "Wheel", &made()).is_err());
        let collision = settings.collision.clone().unwrap();
        assert_eq!((collision.added.len(), collision.removed), (1, vec!["Hull".to_owned()]));

        regenerate(&mut settings, &ModelChange { collision: Some(Some(CollisionMode::Hulls)), ..Default::default() });
        let collision = settings.collision.clone().unwrap();
        assert_eq!((collision.mode, collision.added.len(), collision.removed.len()), (Some(CollisionMode::Hulls), 1, 0));
        // One added by hand leaves no trace.
        remove(&mut settings, "Box 2", &made()).unwrap();
        assert_eq!(settings.collision.unwrap(), oxide_project::CollisionSettings { mode: Some(CollisionMode::Hulls), ..Default::default() });
    }
}
