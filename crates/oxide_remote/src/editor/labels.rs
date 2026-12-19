//! Labels in the viewport: short texts tied to a place of the world (the
//! value of a handle, the weight of a zone), drawn as interface text over the
//! picture, the same size at any distance, on a dark plate so they read on any
//! background, and moved apart when they would cover each other.
//!
//! Any system asks for a label every frame ([`ViewportLabels::add`]); they
//! are placed after the transforms, in `PostUpdate`.

use super::{EditorCamera, EditorOnly, EditorState};
use bevy::prelude::*;

/// What a label says, where, and how important it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    /// In the world.
    pub position: Vec3,
    pub text: String,
    /// The accent: a bar on the left of the plate.
    pub color: Color,
    /// Logical pixels from the projected position to the left edge and the
    /// vertical middle of the plate.
    pub offset: Vec2,
    /// Higher first: when two would cover each other, the lower one moves.
    pub priority: i32,
}

/// The labels asked for in this frame.
#[derive(Resource, Default)]
pub struct ViewportLabels(Vec<Label>);

impl ViewportLabels {
    /// A label next to `position`, 12 pixels to its right.
    pub fn add(&mut self, position: Vec3, text: impl Into<String>, color: Color) {
        self.add_with(Label { position, text: text.into(), color, offset: Vec2::new(12.0, 0.0), priority: 0 });
    }

    pub fn add_with(&mut self, label: Label) {
        self.0.push(label);
    }

    pub fn labels(&self) -> &[Label] {
        &self.0
    }
}

/// The node of the labels and the plates in it, kept from frame to frame.
#[derive(Component)]
struct LabelLayer;

#[derive(Component)]
struct Plate;

#[derive(Component)]
struct PlateText;

#[derive(Component)]
struct PlateAccent;

const FONT_SIZE: f32 = 13.0;
/// The plate around the text, in logical pixels.
const PAD_X: f32 = 6.0;
const HEIGHT: f32 = 20.0;
const ACCENT: f32 = 3.0;
/// The width of a character, to tell plates apart before the text is laid out.
const CHAR_WIDTH: f32 = 7.2;
/// The same font as the editor.
const FONT: &[u8] = include_bytes!("../../../oxide_ui/builtin/ui/fonts/Roboto-Regular.ttf");

pub(super) fn plugin(app: &mut App) {
    app.init_resource::<ViewportLabels>().add_systems(
        PostUpdate,
        place.after(TransformSystems::Propagate).after(super::component_handles::draw).before(bevy::ui::UiSystems::Prepare),
    );
}

/// Where each label goes on screen: its rectangle, in the order of
/// importance, each moved down (then up) until it covers none placed before it.
fn arrange(wanted: &[(usize, Rect, i32)]) -> Vec<(usize, Rect)> {
    let mut order: Vec<&(usize, Rect, i32)> = wanted.iter().collect();
    order.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.min.y.total_cmp(&b.1.min.y)).then(a.0.cmp(&b.0)));
    let mut placed: Vec<(usize, Rect)> = Vec::with_capacity(wanted.len());
    for (index, rect, _) in order {
        let free = |candidate: &Rect| placed.iter().all(|(_, other)| candidate.intersect(*other).is_empty());
        let step = rect.height() + 2.0;
        let moved = (0..12)
            .flat_map(|i| [i as f32, -(i as f32)])
            .map(|shift| Rect::from_corners(rect.min + Vec2::Y * shift * step, rect.max + Vec2::Y * shift * step))
            .find(|candidate| free(candidate))
            .unwrap_or(*rect);
        placed.push((*index, moved));
    }
    placed
}

#[allow(clippy::too_many_arguments)]
fn place(
    mut labels: ResMut<ViewportLabels>,
    state: Res<EditorState>,
    camera: Query<(&Camera, &GlobalTransform), With<EditorCamera>>,
    layer: Query<Entity, With<LabelLayer>>,
    mut plates: Query<(Entity, &mut Node, &mut Visibility, &Children), With<Plate>>,
    mut texts: Query<(&mut Text, &mut TextColor), With<PlateText>>,
    mut accents: Query<&mut BackgroundColor, With<PlateAccent>>,
    scale: Option<Res<UiScale>>,
    mut fonts: ResMut<Assets<Font>>,
    mut font: Local<Option<Handle<Font>>>,
    mut commands: Commands,
) {
    let wanted = std::mem::take(&mut labels.0);
    let layer = match layer.single() {
        Ok(layer) => layer,
        Err(_) => {
            commands.spawn((
                Name::new("Viewport Labels"),
                EditorOnly,
                LabelLayer,
                super::ViewportOverlay,
                Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
                // Over the actor icons, under the viewport captions.
                GlobalZIndex(i32::MAX - 2),
                bevy::picking::Pickable::IGNORE,
            ));
            return;
        }
    };
    let shown = !state.viewing_game() && !state.show.game_view;
    let on_screen: Vec<(usize, Rect, i32)> = match camera.single() {
        Ok((camera, view)) if shown => wanted
            .iter()
            .enumerate()
            .filter(|(_, label)| (label.position - view.translation()).dot(view.forward().as_vec3()) > 0.05)
            .filter_map(|(index, label)| {
                let at = camera.world_to_viewport(view, label.position).ok()? + label.offset;
                let width = label.text.chars().count() as f32 * CHAR_WIDTH + PAD_X * 2.0 + ACCENT;
                Some((index, Rect::new(at.x, at.y - HEIGHT / 2.0, at.x + width, at.y + HEIGHT / 2.0), label.priority))
            })
            .collect(),
        _ => Vec::new(),
    };
    let placed = arrange(&on_screen);

    // The game's interface may be scaled: the labels are not.
    let ui_scale = scale.map_or(1.0, |scale| scale.0.max(0.01));
    let px = |value: f32| Val::Px(value / ui_scale);
    let mut free: Vec<(Entity, Mut<Node>, Mut<Visibility>, &Children)> = plates.iter_mut().collect();
    for (index, rect) in placed {
        let label = &wanted[index];
        if let Some((_, mut node, mut visibility, children)) = free.pop() {
            node.left = px(rect.min.x);
            node.top = px(rect.min.y);
            *visibility = Visibility::Inherited;
            for child in children.iter() {
                if let Ok((mut text, mut color)) = texts.get_mut(child) {
                    if text.0 != label.text {
                        text.0.clone_from(&label.text);
                    }
                    color.0 = Color::WHITE;
                }
                if let Ok(mut accent) = accents.get_mut(child) {
                    accent.0 = label.color.with_alpha(1.0);
                }
            }
            continue;
        }
        let font = font.get_or_insert_with(|| fonts.add(Font::from_bytes(FONT.to_vec()))).clone();
        commands.spawn((
            Name::new("Viewport Label"),
            EditorOnly,
            Plate,
            ChildOf(layer),
            Node {
                position_type: PositionType::Absolute,
                left: px(rect.min.x),
                top: px(rect.min.y),
                height: px(HEIGHT),
                align_items: AlignItems::Center,
                column_gap: px(PAD_X - 1.0),
                padding: UiRect::right(px(PAD_X)),
                border_radius: BorderRadius::all(px(4.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(Color::srgba(0.06, 0.06, 0.07, 0.82)),
            bevy::picking::Pickable::IGNORE,
            children![
                (PlateAccent, Node { width: px(ACCENT), height: Val::Percent(100.0), ..default() }, BackgroundColor(label.color.with_alpha(1.0)), bevy::picking::Pickable::IGNORE),
                (
                    PlateText,
                    Text::new(label.text.clone()),
                    TextFont { font: font.into(), font_size: FontSize::Px(FONT_SIZE / ui_scale), ..default() },
                    TextColor(Color::WHITE),
                    bevy::picking::Pickable::IGNORE,
                ),
            ],
        ));
    }
    // The plates no label needs this frame wait, hidden.
    for (_, _, mut visibility, _) in free {
        *visibility = Visibility::Hidden;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systems_initialize() {
        IntoSystem::into_system(place).initialize(&mut World::new());
    }

    #[test]
    fn labels_that_would_cover_each_other_move_apart() {
        let rect = |x: f32, y: f32| Rect::new(x, y, x + 80.0, y + HEIGHT);
        let placed = arrange(&[(0, rect(100.0, 100.0), 0), (1, rect(120.0, 105.0), 0), (2, rect(400.0, 100.0), 0)]);
        let at = |index: usize| placed.iter().find(|(i, _)| *i == index).unwrap().1;
        assert!(at(0).intersect(at(1)).is_empty(), "{:?} {:?}", at(0), at(1));
        assert_eq!(at(2), rect(400.0, 100.0), "one far away stays where it is");
        assert_eq!(at(0), rect(100.0, 100.0), "the first stays, the second moves");
    }

    #[test]
    fn the_more_important_label_keeps_its_place() {
        let rect = Rect::new(0.0, 0.0, 80.0, HEIGHT);
        let placed = arrange(&[(0, rect, 0), (1, rect, 5)]);
        assert_eq!(placed[0], (1, rect));
        assert_ne!(placed[1].1, rect);
    }
}
