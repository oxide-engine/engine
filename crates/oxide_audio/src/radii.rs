//! The attenuation of the sound emitters in the editor viewport, as Unreal
//! shows it: two spheres around each spatial emitter, the inner radius
//! (full volume, `min_distance`) and the outer one (silence, `max_distance`).
//!
//! - Each sphere is drawn by its outline as the camera sees it, plus its
//!   three great circles, fainter; where a line passes behind the geometry
//!   it stays visible as a thinner, fainter line.
//! - A ramp from the centre to the outer outline shows how loud the sound is
//!   at each distance with the chosen falloff curve, and the two radii are
//!   written in metres next to it.
//! - The selected emitters always show their radii; with Show › Sound
//!   Attenuation the others show theirs too, faint.
//! - The outlines of the selected emitters are handles (`oxide_remote`'s
//!   [`RadiusHandles`]): dragging one changes the radius, one undo step in
//!   the editor, and Details follows. The inner radius never passes the
//!   outer one.

use bevy::prelude::*;
use oxide_remote::editor::{EditorCamera, EditorGizmos, EditorState, HelperGizmos, HiddenHelperGizmos, RadiusHandle, RadiusHandles};

use crate::emitter::{AudioEmitter, EmitterPlayback, Falloff};

/// Full volume: the violet of the sound icons, light.
const INNER_COLOR: Color = Color::srgb(0.80, 0.62, 1.0);
/// Silence: a cooler blue-violet.
const OUTER_COLOR: Color = Color::srgb(0.45, 0.52, 1.0);
/// The handle under the cursor or dragged, as the gizmo's.
const ACTIVE_COLOR: Color = Color::srgb(1.0, 0.85, 0.05);
/// Opacity of the radii of the emitters that are not selected.
const UNSELECTED_ALPHA: f32 = 0.35;
/// Opacity of the lines behind the geometry, relative to the visible ones.
const HIDDEN_ALPHA: f32 = 0.3;
/// Height of the labels in logical pixels.
const LABEL_PIXELS: f32 = 13.0;
/// Size of the handle squares on the outlines, in logical pixels.
const HANDLE_PIXELS: f32 = 7.0;
/// The outer radius can grow up to here (metres).
const MAX_RADIUS: f32 = 100_000.0;

const INNER_FIELD: &str = ".min_distance";
const OUTER_FIELD: &str = ".max_distance";

pub(crate) fn plugin(app: &mut App) {
    app.add_systems(Update, offer_handles.before(oxide_remote::editor::EditorHandles))
        .add_systems(PostUpdate, draw_radii.after(crate::AudioSystems));
}

/// The emitters whose attenuation can be seen: spatial, with a falloff.
fn attenuated(emitter: &AudioEmitter) -> bool {
    emitter.spatial && emitter.falloff != Falloff::Constant
}

/// The radii are drawn: the editor camera looks at the scene and Game View is off.
fn radii_visible(editor: &EditorState) -> bool {
    !editor.viewing_game() && !editor.show.game_view
}

/// The outlines of the selected emitters can be dragged.
fn offer_handles(
    editor: Option<Res<EditorState>>,
    handles: Option<ResMut<RadiusHandles>>,
    emitters: Query<(&AudioEmitter, &GlobalTransform)>,
) {
    let (Some(editor), Some(mut handles)) = (editor, handles) else { return };
    if !radii_visible(&editor) {
        return;
    }
    let component = <AudioEmitter as TypePath>::type_path();
    for entity in &editor.selection {
        let Ok((emitter, transform)) = emitters.get(*entity) else { continue };
        if !attenuated(emitter) {
            continue;
        }
        let centre = transform.translation();
        let (inner, outer) = (emitter.min_distance.max(0.0), emitter.max_distance.max(0.0));
        handles.offer(RadiusHandle { entity: *entity, component, field: INNER_FIELD, label: "Inner Radius", centre, radius: inner, min: 0.0, max: outer });
        handles.offer(RadiusHandle { entity: *entity, component, field: OUTER_FIELD, label: "Outer Radius", centre, radius: outer, min: inner, max: MAX_RADIUS });
    }
}

/// The lines of the radii, visible and hidden.
struct Painter<'a, 'w0, 's0, 'w1, 's1, 'w2, 's2> {
    visible: &'a mut Gizmos<'w0, 's0, HelperGizmos>,
    hidden: &'a mut Gizmos<'w1, 's1, HiddenHelperGizmos>,
    on_top: &'a mut Gizmos<'w2, 's2, EditorGizmos>,
    camera: &'a Camera,
    camera_transform: &'a GlobalTransform,
}

impl Painter<'_, '_, '_, '_, '_, '_, '_> {
    fn line(&mut self, a: Vec3, b: Vec3, color: Color) {
        self.visible.line(a, b, color);
        self.hidden.line(a, b, color.with_alpha(color.alpha() * HIDDEN_ALPHA));
    }

    fn circle(&mut self, centre: Vec3, radius: f32, normal: Vec3, color: Color) {
        let points: Vec<Vec3> = oxide_remote::editor::circle_points(centre, radius, normal, 96).collect();
        for index in 0..points.len() {
            self.line(points[index], points[(index + 1) % points.len()], color);
        }
    }

    /// World units per logical pixel at `point`.
    fn pixel(&self, point: Vec3) -> f32 {
        let up = self.camera_transform.up().as_vec3();
        let distance = (point - self.camera_transform.translation()).length().max(0.01);
        let step = distance * 0.01;
        let on_screen = self
            .camera
            .world_to_viewport(self.camera_transform, point)
            .ok()
            .zip(self.camera.world_to_viewport(self.camera_transform, point + up * step).ok())
            .map(|(a, b)| a.distance(b))
            .filter(|pixels| *pixels > 1e-3);
        on_screen.map_or(distance * 0.001, |pixels| step / pixels)
    }

    /// A sphere: its outline as the camera sees it, and its great circles fainter.
    fn sphere(&mut self, centre: Vec3, radius: f32, color: Color, circles: bool) -> Option<(Vec3, f32, Vec3)> {
        if radius <= 0.0 {
            return None;
        }
        let outline = oxide_remote::editor::sphere_outline(centre, radius, self.camera_transform.translation());
        if let Some((outline_centre, outline_radius, normal)) = outline {
            self.circle(outline_centre, outline_radius, normal, color);
        }
        if circles {
            let faint = color.with_alpha(color.alpha() * 0.35);
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                self.circle(centre, radius, axis, faint);
            }
        } else {
            // Close to a sphere (or inside it) its outline goes round the
            // whole picture: the level ring still shows how far it reaches.
            self.circle(centre, radius, Vec3::Z, color);
        }
        outline
    }

    /// Small squares on an outline at the top, bottom, left and right of the
    /// picture: the radius can be grabbed there (and anywhere on the outline).
    fn handles(&mut self, outline: (Vec3, f32, Vec3), color: Color) {
        let (centre, radius, _) = outline;
        let rotation = oxide_remote::editor::facing_camera(self.camera_transform);
        let (right, up) = (rotation * Vec3::X, rotation * Vec3::Y);
        for direction in [up, -up, right, -right] {
            let at = centre + direction * radius;
            let size = self.pixel(at) * HANDLE_PIXELS;
            self.on_top.rect(Isometry3d::new(at, rotation), Vec2::splat(size), color);
        }
    }

    /// Text facing the camera, its left end at `at`, with a shadow.
    fn label(&mut self, at: Vec3, text: &str, color: Color) {
        let rotation = oxide_remote::editor::facing_camera(self.camera_transform);
        let pixel = self.pixel(at);
        let height = LABEL_PIXELS * pixel;
        let (right, up) = (rotation * Vec3::X, rotation * Vec3::Y);
        let shadow = (right - up) * pixel * 1.2;
        // The text first, then its shadow: the first line drawn at a depth wins.
        for (offset, color) in [(Vec3::ZERO, color), (shadow, Color::srgba(0.0, 0.0, 0.0, 0.8))] {
            self.hidden.text(Isometry3d::new(at + offset, rotation), text, height, Vec2::new(-0.5, 0.0), color);
        }
    }
}

/// How loud the sound is at a distance, as the ear judges it: linear in
/// decibels between full volume (1) and kira's silence (0, -60 dB). With the
/// `Linear` falloff the ramp is straight, `Gentle` stays up, `Steep` drops.
fn loudness(falloff: Falloff, distance: f32, min: f32, max: f32) -> f32 {
    let silence = kira::Decibels::SILENCE.0;
    (1.0 - falloff.gain_db(distance, min, max) / silence).clamp(0.0, 1.0)
}

fn metres(value: f32) -> String {
    if value < 10.0 { format!("{value:.1} m") } else { format!("{value:.0} m") }
}

#[allow(clippy::too_many_arguments)]
fn draw_radii(
    editor: Option<Res<EditorState>>,
    handles: Option<Res<RadiusHandles>>,
    emitters: Query<(Entity, &AudioEmitter, &GlobalTransform, &EmitterPlayback)>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    // Optional: the gizmo groups exist only if the game has the editor
    // plugins (outside the editor, e.g. in examples, Bevy would panic on
    // parameter validation).
    visible: Option<Gizmos<HelperGizmos>>,
    hidden: Option<Gizmos<HiddenHelperGizmos>>,
    on_top: Option<Gizmos<EditorGizmos>>,
) {
    let (Some(editor), Some(handles), Some(mut visible), Some(mut hidden), Some(mut on_top)) = (editor, handles, visible, hidden, on_top) else {
        return;
    };
    if !radii_visible(&editor) {
        return;
    }
    let Ok((camera, camera_transform)) = camera.single() else { return };
    let mut painter = Painter { visible: &mut visible, hidden: &mut hidden, on_top: &mut on_top, camera, camera_transform };
    let rotation = oxide_remote::editor::facing_camera(camera_transform);
    let right = rotation * Vec3::X;
    for (entity, emitter, transform, playback) in &emitters {
        let selected = editor.selection.contains(&entity);
        if !attenuated(emitter) || !(selected || editor.show.audio_radii) {
            continue;
        }
        let centre = transform.translation();
        let alpha = if selected { 1.0 } else { UNSELECTED_ALPHA };
        // Brighter while it plays.
        let tint = |color: Color| if playback.playing { color.lighter(0.08) } else { color };
        let inner = emitter.min_distance.max(0.0);
        let outer = emitter.max_distance.max(inner);
        let inner_active = handles.highlighted(entity, INNER_FIELD);
        let outer_active = handles.highlighted(entity, OUTER_FIELD);
        let inner_color = if inner_active { ACTIVE_COLOR } else { tint(INNER_COLOR) }.with_alpha(alpha);
        let outer_color = if outer_active { ACTIVE_COLOR } else { tint(OUTER_COLOR) }.with_alpha(alpha);
        let inner_outline = painter.sphere(centre, inner, inner_color, selected);
        let outer_outline = painter.sphere(centre, outer, outer_color, selected);
        if !selected {
            continue;
        }
        if editor.show.gizmos {
            if let Some(outline) = inner_outline {
                painter.handles(outline, inner_color);
            }
            if let Some(outline) = outer_outline {
                painter.handles(outline, outer_color);
            }
        }
        // The loudness ramp: from the centre towards the right of the picture,
        // as far as the outer outline (or the outer radius, from inside).
        let reach = outer_outline.map_or(outer, |(outline_centre, radius, _)| (outline_centre + right * radius - centre).length());
        if reach > 0.0 {
            let steps = 32;
            let points = (0..=steps).map(|step| {
                let t = step as f32 / steps as f32;
                let level = loudness(emitter.falloff, outer * t, inner, outer);
                (centre + right * reach * t, inner_color.mix(&outer_color, t).with_alpha(0.15 + 0.85 * level))
            });
            painter.visible.linestrip_gradient(points.clone());
            painter.hidden.linestrip_gradient(points.map(|(point, color)| (point, color.with_alpha(color.alpha() * HIDDEN_ALPHA))));
            // Marks where the two radii cross the ramp, with their values.
            for (radius, color, active, field) in [(inner, inner_color, inner_active, INNER_FIELD), (outer, outer_color, outer_active, OUTER_FIELD)] {
                let at = centre + right * (reach * radius / outer.max(1e-3));
                let up = rotation * Vec3::Y * painter.pixel(at) * 5.0;
                painter.on_top.line(at - up, at + up, color);
                let text = metres(handles.dragging(entity, field).unwrap_or(radius));
                let label_color = if active { ACTIVE_COLOR } else { Color::WHITE.with_alpha(0.9) };
                painter.label(at + up * 1.6, &text, label_color);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_have_valid_access() {
        IntoSystem::into_system(offer_handles).initialize(&mut World::new());
        IntoSystem::into_system(draw_radii).initialize(&mut World::new());
    }

    #[test]
    fn loudness_follows_the_falloff() {
        for falloff in [Falloff::Linear, Falloff::Gentle, Falloff::Steep] {
            assert!((loudness(falloff, 0.5, 1.0, 30.0) - 1.0).abs() < 1e-4, "full inside the inner radius");
            assert!(loudness(falloff, 30.0, 1.0, 30.0) < 1e-3, "silent at the outer radius");
        }
        // Linear is straight in decibels; Gentle stays louder than Steep halfway.
        assert!((loudness(Falloff::Linear, 15.5, 1.0, 30.0) - 0.5).abs() < 1e-3);
        assert!(loudness(Falloff::Gentle, 15.0, 1.0, 30.0) > loudness(Falloff::Steep, 15.0, 1.0, 30.0));
        assert_eq!(loudness(Falloff::Constant, 100.0, 1.0, 30.0), 1.0);
    }

    #[test]
    fn handles_only_for_attenuated_emitters() {
        assert!(attenuated(&AudioEmitter::default()));
        assert!(!attenuated(&AudioEmitter::music("music/theme.ogg")));
        assert!(!attenuated(&AudioEmitter { falloff: Falloff::Constant, ..default() }));
    }
}
