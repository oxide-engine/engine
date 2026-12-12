//! Lo scheletro disegnato sopra i personaggi: nell'anteprima dell'Asset Editor
//! (ossa, nomi, osso scelto, percorso del root motion) e nel viewport (menu
//! Show › Skeletons). Lo disegna il gioco con i gizmo, quindi è sempre nello
//! stesso frame della mesh.

use crate::animator::AnimatorRuntime;
use crate::preview::{AnimPreview, AnimPreviewCamera, AnimPreviewModel, PREVIEW_LAYER};
use bevy::camera::visibility::RenderLayers;
use bevy::mesh::skinning::SkinnedMesh;
use bevy::platform::collections::HashSet;
use bevy::prelude::*;
use oxide_axes::{UP, look_right};
use oxide_remote::editor::EditorState;
use std::f32::consts::PI;

const BONE: Color = Color::srgb(0.45, 0.85, 1.0);
const SELECTED: Color = Color::srgb(1.0, 0.55, 0.1);
const ROOT_PATH: Color = Color::srgb(0.4, 1.0, 0.4);
/// Altezza dei nomi rispetto alla distanza dalla camera.
const LABEL_SIZE: f32 = 0.011;

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct PreviewBones;

#[derive(Default, Reflect, GizmoConfigGroup)]
pub struct SceneBones;

pub(crate) fn plugin(app: &mut App) {
    let front = |layers: RenderLayers| GizmoConfig { depth_bias: -1.0, render_layers: layers, ..default() };
    app.insert_gizmo_config(PreviewBones, front(RenderLayers::layer(PREVIEW_LAYER)))
        .insert_gizmo_config(SceneBones, front(RenderLayers::default()))
        .add_systems(PostUpdate, (draw_preview, draw_scene).after(TransformSystems::Propagate));
}

/// Le ossa che deformano una mesh. Un modello senza skin (solo nodi animati)
/// non ne ha: si disegnano tutti i suoi nodi.
fn joints(skins: &Query<&SkinnedMesh>) -> HashSet<Entity> {
    skins.iter().flat_map(|skin| skin.joints.iter().copied()).collect()
}

/// Posizione di ogni osso da disegnare, per indice nello scheletro.
fn positions(runtime: &AnimatorRuntime, joints: &HashSet<Entity>, transforms: &Query<&GlobalTransform>) -> Vec<Option<Vec3>> {
    let skinned = runtime.bones.iter().flatten().any(|bone| joints.contains(bone));
    runtime
        .bones
        .iter()
        .map(|bone| bone.filter(|bone| !skinned || joints.contains(bone)).and_then(|bone| transforms.get(bone).ok()).map(GlobalTransform::translation))
        .collect()
}

fn draw_bones<T: GizmoConfigGroup>(gizmos: &mut Gizmos<T>, runtime: &AnimatorRuntime, positions: &[Option<Vec3>], selected: Option<&str>) {
    let Some(compiled) = &runtime.compiled else { return };
    for (bone, at) in compiled.skeleton.bones.iter().zip(positions) {
        let Some(at) = *at else { continue };
        let is_selected = selected == Some(bone.name.as_str());
        if is_selected {
            gizmos.sphere(at, 0.03, SELECTED);
        }
        // Un osso va dal suo genitore a lui: lo si vede come l'osso del genitore.
        let Some((parent, from)) = bone.parent.and_then(|p| Some((p, positions.get(p).copied().flatten()?))) else { continue };
        let color = if selected == Some(compiled.skeleton.bones[parent].name.as_str()) { SELECTED } else { BONE };
        octahedron(gizmos, from, at, color);
    }
}

/// La forma classica delle ossa: largo vicino alla base, a punta sul figlio.
fn octahedron<T: GizmoConfigGroup>(gizmos: &mut Gizmos<T>, from: Vec3, to: Vec3, color: Color) {
    let Some(axis) = (to - from).try_normalize() else { return };
    let length = from.distance(to);
    let (u, v) = axis.any_orthonormal_pair();
    let width = (length * 0.1).min(0.035);
    let middle = from + axis * length * 0.15;
    let ring = [middle + u * width, middle + v * width, middle - u * width, middle - v * width];
    for (i, corner) in ring.into_iter().enumerate() {
        gizmos.line(from, corner, color);
        gizmos.line(corner, to, color);
        gizmos.line(corner, ring[(i + 1) % 4], color);
    }
}

fn draw_preview(
    preview: Res<AnimPreview>,
    models: Query<(&AnimatorRuntime, &GlobalTransform), With<AnimPreviewModel>>,
    camera: Query<&GlobalTransform, With<AnimPreviewCamera>>,
    skins: Query<&SkinnedMesh>,
    transforms: Query<&GlobalTransform>,
    mut gizmos: Gizmos<PreviewBones>,
) {
    let show = preview.show;
    if !preview.open || !(show.skeleton || show.bone_names || show.root_motion || preview.bone.is_some()) {
        return;
    }
    let (Ok((runtime, model)), Ok(camera)) = (models.single(), camera.single()) else { return };
    let Some(compiled) = &runtime.compiled else { return };
    let positions = positions(runtime, &joints(&skins), &transforms);
    if show.skeleton {
        draw_bones(&mut gizmos, runtime, &positions, preview.bone.as_deref());
    } else if let Some((at, _)) = preview.bone.as_deref().and_then(|name| compiled.skeleton.index(name)).and_then(|i| Some((positions.get(i).copied()??, i))) {
        gizmos.sphere(at, 0.03, SELECTED);
    }
    // I nomi che cadrebbero sopra un altro (le dita) si saltano: vince chi sta
    // più su nello scheletro, e l'osso scelto sempre.
    let mut taken: Vec<(Vec2, f32)> = Vec::new();
    let is_selected = |name: &str| preview.bone.as_deref() == Some(name);
    let mut labels: Vec<_> = compiled.skeleton.bones.iter().zip(&positions).collect();
    labels.sort_by_key(|(bone, _)| !is_selected(&bone.name));
    for (bone, at) in labels {
        let selected = is_selected(&bone.name);
        let Some(at) = at.filter(|_| show.bone_names || selected) else { continue };
        let size = camera.translation().distance(at) * LABEL_SIZE;
        let local = camera.affine().inverse().transform_point3(at) / size;
        // The local X of a camera is the left of the picture.
        let spot = Vec2::new(-local.x, local.y);
        let width = bone.name.len() as f32 * 0.8;
        let free = taken.iter().all(|(other, w)| {
            (spot.y - other.y).abs() > 1.3 || spot.x > other.x + w || spot.x + width < other.x
        });
        if !free {
            continue;
        }
        taken.push((spot, width));
        // The text runs along its X: turned around, to the right of the picture.
        let place = Isometry3d::new(at + look_right(camera.rotation()) * size, camera.rotation() * Quat::from_rotation_y(PI));
        gizmos.text(place, &bone.name, size, Vec2::new(-0.5, 0.0), if selected { SELECTED } else { Color::WHITE });
    }
    if show.root_motion {
        draw_root_path(&mut gizmos, runtime, model, &transforms);
    }
}

/// Il percorso che la clip farebbe fare al personaggio, dal punto in cui è ora.
fn draw_root_path(gizmos: &mut Gizmos<PreviewBones>, runtime: &AnimatorRuntime, model: &GlobalTransform, transforms: &Query<&GlobalTransform>) {
    let Some(compiled) = &runtime.compiled else { return };
    let (clip, time) = match runtime.machine.preview {
        Some((clip, cursor)) => (clip, cursor.time),
        None => {
            let Some(top) = runtime.machine.current(0) else { return };
            let clips = compiled.machine.layers[0].states[top.state].motion.clips();
            let Some((k, cursor)) = top.cursors.iter().enumerate().max_by(|a, b| a.1.weight.total_cmp(&b.1.weight)) else { return };
            (clips[k], cursor.time)
        }
    };
    let Some(track) = &compiled.clips[clip].root else { return };
    // I campioni sono nello spazio del genitore dell'osso radice.
    let space = compiled
        .root_bone
        .and_then(|root| compiled.skeleton.bones[root].parent)
        .and_then(|parent| runtime.bones[parent])
        .and_then(|parent| transforms.get(parent).ok())
        .unwrap_or(model);
    let (now, yaw) = track.at(time);
    let heading = Quat::from_rotation_z(track.at(0.0).1 - yaw);
    let origin = model.translation() + UP * 0.01;
    let points: Vec<Vec3> = (0..track.translation.len())
        .map(|i| {
            let step = track.translation[i] - now;
            let moved = space.affine().transform_vector3(heading * step.with_z(0.0));
            origin + moved.with_z(0.0)
        })
        .collect();
    let (Some(&first), Some(&last)) = (points.first(), points.last()) else { return };
    gizmos.linestrip(points, ROOT_PATH);
    if first.distance(last) > 0.05 {
        let before = last - (last - first).normalize() * 0.12;
        gizmos.arrow(before, last, ROOT_PATH);
    }
}

fn draw_scene(
    editor: Option<Res<EditorState>>,
    animators: Query<&AnimatorRuntime, Without<AnimPreviewModel>>,
    skins: Query<&SkinnedMesh>,
    transforms: Query<&GlobalTransform>,
    mut gizmos: Gizmos<SceneBones>,
) {
    if !editor.is_some_and(|editor| editor.show.skeletons) || animators.is_empty() {
        return;
    }
    let joints = joints(&skins);
    for runtime in &animators {
        draw_bones(&mut gizmos, runtime, &positions(runtime, &joints, &transforms), None);
    }
}
