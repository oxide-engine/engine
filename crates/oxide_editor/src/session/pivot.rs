//! Edit Pivot: the origin of a model placed in the level, moved by hand.
//!
//! A marker appears on the pivot of the selected model and the gizmo moves
//! it. Apply writes where it ended up into the model's import settings
//! (`pivot_offset`, in the model's own axes), so every instance of the model
//! gets the new pivot; the instances in the open level move so they stay
//! where they are on screen. Cancel removes the marker.

use super::Session;
use crate::brp::{BrpClient, NAME, TRANSFORM};
use crate::i18n::{tr, trf};
use crate::toasts::Toast;
use crate::undo::{Command, Edit};
use anyhow::{Context as _, Result, bail};
use gpui::Context;
use oxide_axes::glam::{Quat, Vec3};
use oxide_protocol::editing::EntityKind;
use serde_json::{Value, json};

const ASSET_INSTANCE: &str = "oxide_runtime::instances::AssetInstance";

/// Edit Pivot in progress.
#[derive(Clone, Debug, PartialEq)]
pub struct PivotEdit {
    /// The model being changed.
    pub model: u64,
    /// Its asset (`props/chair.glb`).
    pub path: String,
    /// The marker the gizmo moves.
    pub marker: u64,
}

/// Translation, rotation and scale of a `Transform` as the game sends it.
fn transform(value: &Value) -> Result<(Vec3, Quat, Vec3)> {
    let three = |key: &str| -> Result<Vec3> {
        let list: [f32; 3] = serde_json::from_value(value[key].clone()).with_context(|| format!("Transform without {key}"))?;
        Ok(Vec3::from_array(list))
    };
    let rotation: [f32; 4] = serde_json::from_value(value["rotation"].clone()).context("Transform without rotation")?;
    Ok((three("translation")?, Quat::from_array(rotation), three("scale")?))
}

/// The Transform and the model asset of an entity.
fn model_of(client: &BrpClient, entity: u64) -> Result<(Value, Option<String>)> {
    let result = client.call("world.get_components", Some(json!({ "entity": entity, "components": [TRANSFORM, ASSET_INSTANCE], "strict": false })))?;
    let transform = result["components"][TRANSFORM].clone();
    if transform.is_null() {
        bail!("the entity has no Transform");
    }
    let path = result["components"][ASSET_INSTANCE]["path"].as_str().map(str::to_owned);
    Ok((transform, path))
}

/// Where the pivot moves, in the model's own axes: from the model's origin
/// (`translation`, `rotation`, `scale`) to `marker`, in the world.
pub fn local_offset(translation: Vec3, rotation: Quat, scale: Vec3, marker: Vec3) -> Vec3 {
    let safe = Vec3::select(scale.abs().cmpgt(Vec3::splat(1e-6)), scale, Vec3::ONE);
    rotation.inverse() * (marker - translation) / safe
}

impl Session {
    /// Starts Edit Pivot on a model placed in the level.
    pub fn start_pivot_edit(&mut self, model: u64, cx: &mut Context<Self>) {
        if self.pivot_edit.is_some() {
            self.cancel_pivot_edit(cx);
        }
        self.run_brp(
            "Edit Pivot",
            cx,
            move |client| {
                let (value, path) = model_of(client, model)?;
                let path = path.filter(|path| {
                    let lower = path.to_ascii_lowercase();
                    lower.ends_with(".glb") || lower.ends_with(".gltf")
                });
                let path = path.context("Edit Pivot works on models (glTF, GLB, FBX) placed in the level")?;
                let (translation, rotation, _) = transform(&value)?;
                let marker = client.create_entity(EntityKind::Empty, None)?;
                client.write_field(marker, NAME, "", json!("Pivot"))?;
                client.write_field(marker, TRANSFORM, "", json!({ "translation": translation.to_array(), "rotation": rotation.to_array(), "scale": [1.0, 1.0, 1.0] }))?;
                Ok(PivotEdit { model, path, marker })
            },
            |this, edit, cx| {
                let marker = edit.marker;
                this.pivot_edit = Some(edit);
                this.refresh_entities(cx);
                this.set_selection(vec![marker], cx);
                cx.notify();
            },
        );
    }

    /// Removes the marker; the model stays as it was.
    pub fn cancel_pivot_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.pivot_edit.take() else { return };
        self.run_brp(
            "Edit Pivot",
            cx,
            move |client| client.despawn_entities(&[edit.marker]).map(|_| edit.model),
            |this, model, cx| {
                this.refresh_entities(cx);
                this.set_selection(vec![model], cx);
                cx.notify();
            },
        );
    }

    /// Writes where the marker is as the model's new pivot.
    pub fn apply_pivot_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.pivot_edit.take() else { return };
        let path = edit.path.clone();
        cx.notify();
        self.run_brp(
            "Edit Pivot",
            cx,
            move |client| {
                let (marker, _) = model_of(client, edit.marker)?;
                let (marker, _, _) = transform(&marker)?;
                let (model, _) = model_of(client, edit.model)?;
                let (translation, rotation, scale) = transform(&model)?;
                let offset = local_offset(translation, rotation, scale, marker);
                // Every instance of the model in the level moves by the same
                // amount in its own axes, so nothing moves on screen.
                let rows = client.call("world.query", Some(json!({ "data": { "components": [TRANSFORM, ASSET_INSTANCE] } })))?;
                let mut edits = Vec::new();
                for row in rows.as_array().into_iter().flatten() {
                    let components = &row["components"];
                    if components[ASSET_INSTANCE]["path"].as_str() != Some(edit.path.as_str()) {
                        continue;
                    }
                    let Some(entity) = row["entity"].as_u64() else { continue };
                    let before = components[TRANSFORM]["translation"].clone();
                    let (translation, rotation, scale) = transform(&components[TRANSFORM])?;
                    let after = json!((translation + rotation * (scale * offset)).to_array());
                    client.write_field(entity, TRANSFORM, ".translation", after.clone())?;
                    edits.push(Edit { label: tr("Edit Pivot").to_string(), entity, component: TRANSFORM.to_owned(), path: ".translation".to_owned(), before, after });
                }
                client.despawn_entities(&[edit.marker])?;
                Ok((edit.model, offset, edits))
            },
            move |this, (model, offset, edits), cx| {
                if !edits.is_empty() {
                    this.undo.record(Command::Batch { label: tr("Edit Pivot").to_string(), commands: edits.into_iter().map(Command::Write).collect() });
                }
                this.refresh_entities(cx);
                this.set_selection(vec![model], cx);
                let changed = crate::project::ProjectState::global(cx).update(cx, |state, cx| {
                    state.update_settings(
                        &path,
                        move |meta| {
                            let gltf = meta.gltf.get_or_insert_with(Default::default);
                            let total = Vec3::from_array(gltf.pivot_offset.unwrap_or_default()) + offset;
                            gltf.pivot_offset = (total.length() > 1e-6).then_some(total.to_array());
                        },
                        cx,
                    )
                });
                match changed {
                    Ok(()) => Toast::success(tr("Pivot moved"))
                        .text(trf("{name} has its new pivot everywhere it is used. Reset it in Import Settings.", &[("name", &crate::project::file_name(&path))]))
                        .show(cx),
                    Err(error) => Toast::error(tr("Cannot move the pivot")).text(format!("{error:#}")).show(cx),
                };
                cx.notify();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_offset_is_in_the_axes_of_the_model() {
        // A model turned 90° about Z (its front looks along +Y) and twice as big.
        let rotation = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        let offset = local_offset(Vec3::new(10.0, 0.0, 0.0), rotation, Vec3::splat(2.0), Vec3::new(10.0, 2.0, 0.0));
        assert!((offset - Vec3::new(1.0, 0.0, 0.0)).length() < 1e-5, "{offset}");
    }
}
