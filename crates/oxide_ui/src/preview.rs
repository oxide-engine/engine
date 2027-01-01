//! Editor preview: the UI Editor shows the document being
//! edited inside the game, above everything.
//!
//! - the document comes from the file (hot reload) or directly from the editor
//!   (`UiPreview::document`), to see changes immediately;
//! - simulated language and resolution apply only to the preview;
//! - the widget selected in the editor has a frame;
//! - in selection mode a click on the preview picks the widget instead
//!   of using it, and the editor reads it with `oxide.ui.poll`.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use oxide_protocol::ui::{UiPreview, UiPreviewPoll, format_widget_path, parse_widget_path};

use crate::root::{UiRoot, UiRootState, UiScreen, UiWidget, layers};
use crate::world::UiScaling;

/// The preview root.
#[derive(Component)]
pub struct UiPreviewRoot;

#[derive(Resource, Default)]
pub struct UiPreviewState {
    pub root: Option<Entity>,
    pub path: Option<String>,
    pub selected: Option<Vec<usize>>,
    pub resolution: Option<[u32; 2]>,
    pub solo: bool,
    pub select_mode: bool,
    /// Last widget clicked in selection mode (read by the poll).
    pub picked: Option<String>,
    highlight: Option<Entity>,
    blocker: Option<Entity>,
}

pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<UiPreviewState>().add_systems(
        PostUpdate,
        (layout_preview, update_highlight, pick_on_click)
            .chain()
            .after(crate::UiSystems::Build)
            .before(crate::UiSystems::Sync),
    );
}

/// Applies an `oxide.ui.preview` request.
pub fn apply(world: &mut World, request: UiPreview) {
    let Some(path) = request.path.clone() else {
        stop(world);
        return;
    };
    let existing = world.resource::<UiPreviewState>().root.filter(|r| world.get_entity(*r).is_ok());
    let root = match existing {
        Some(root) => {
            if world.get::<UiRoot>(root).is_some_and(|r| r.document != path) {
                world.get_mut::<UiRoot>(root).expect("root").document = path.clone();
            }
            root
        }
        None => world
            .spawn((
                Name::new("UI Preview"),
                UiRoot::new(path.clone()).with_layer(layers::PREVIEW),
                UiScreen::default(),
                UiPreviewRoot,
            ))
            .id(),
    };
    {
        let mut entity = world.entity_mut(root);
        let mut state = entity.get_mut::<UiRootState>().expect("state");
        if let Some(document) = request.document {
            state.override_document = Some(document);
            state.dirty = true;
        } else if state.override_document.take().is_some() {
            state.dirty = true;
        }
        if state.language != request.language {
            state.language = request.language.clone();
            state.dirty = true;
        }
    }
    let solo = request.solo.unwrap_or(true);
    let mut preview = world.resource_mut::<UiPreviewState>();
    preview.root = Some(root);
    preview.path = Some(path);
    preview.selected = request.selected.as_deref().and_then(parse_widget_path);
    preview.resolution = request.resolution.filter(|[w, h]| *w > 0 && *h > 0);
    preview.solo = solo;
    preview.select_mode = request.select_mode.unwrap_or(false);
    // The other roots are hidden (or become visible again).
    let mut query = world.query::<(Entity, &mut UiRootState)>();
    for (entity, mut state) in query.iter_mut(world) {
        let hide = solo && entity != root;
        if state.hidden_by_preview != hide {
            state.hidden_by_preview = hide;
        }
    }
}

fn stop(world: &mut World) {
    let (root, highlight, blocker) = {
        let mut preview = world.resource_mut::<UiPreviewState>();
        let out = (preview.root.take(), preview.highlight.take(), preview.blocker.take());
        *preview = UiPreviewState::default();
        out
    };
    for entity in [root, highlight, blocker].into_iter().flatten() {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
    world.resource_mut::<UiScaling>().simulate = None;
    let mut query = world.query::<&mut UiRootState>();
    for mut state in query.iter_mut(world) {
        if state.hidden_by_preview {
            state.hidden_by_preview = false;
        }
    }
}

/// The state without consuming the clicked widget.
pub fn poll_peek(world: &mut World) -> UiPreviewPoll {
    let preview = world.resource::<UiPreviewState>();
    let root = preview.root;
    let path = preview.path.clone();
    let picked = preview.picked.clone();
    let error = root.and_then(|r| world.get::<UiRootState>(r)).and_then(|s| s.error.clone());
    UiPreviewPoll { active: root.is_some(), path, picked, error }
}

/// The state for the editor's poll.
pub fn poll(world: &mut World) -> UiPreviewPoll {
    let mut preview = world.resource_mut::<UiPreviewState>();
    let picked = preview.picked.take();
    let root = preview.root;
    let path = preview.path.clone();
    let error = root.and_then(|r| world.get::<UiRootState>(r)).and_then(|s| s.error.clone());
    UiPreviewPoll { active: root.is_some(), path, picked, error }
}

/// Simulated resolution: the preview tree sits in a frame with the
/// right proportions, centred in the window.
fn layout_preview(
    mut preview: ResMut<UiPreviewState>,
    mut scaling: ResMut<UiScaling>,
    windows: Query<&Window, With<PrimaryWindow>>,
    states: Query<&UiRootState>,
    mut trees: Query<(&mut Node, Option<&mut Outline>)>,
    ui_scale: Res<UiScale>,
    mut commands: Commands,
) {
    if preview.root.is_some_and(|r| states.get(r).is_err()) {
        preview.root = None;
    }
    let Some(root) = preview.root else {
        if scaling.simulate.is_some() {
            scaling.simulate = None;
        }
        return;
    };
    let Ok(window) = windows.single() else { return };
    let physical = Vec2::new(window.physical_width() as f32, window.physical_height() as f32);
    let (frame, offset) = match preview.resolution {
        Some([w, h]) => {
            let simulated = Vec2::new(w as f32, h as f32);
            let fit = (physical.x / simulated.x).min(physical.y / simulated.y);
            let frame = simulated * fit;
            let new = Some((simulated, frame));
            if scaling.simulate != new {
                scaling.simulate = new;
            }
            (frame, (physical - frame) * 0.5)
        }
        None => {
            if scaling.simulate.is_some() {
                scaling.simulate = None;
            }
            (physical, Vec2::ZERO)
        }
    };
    let Some(tree) = states.get(root).ok().and_then(|s| s.tree) else { return };
    let Ok((mut node, outline)) = trees.get_mut(tree) else { return };
    // From physical pixels to UI units.
    let to_ui = 1.0 / (ui_scale.0 * window.scale_factor()).max(0.0001);
    let wanted = (Val::Px(offset.x * to_ui), Val::Px(offset.y * to_ui), Val::Px(frame.x * to_ui), Val::Px(frame.y * to_ui));
    if (node.left, node.top, node.width, node.height) != wanted {
        node.left = wanted.0;
        node.top = wanted.1;
        node.width = wanted.2;
        node.height = wanted.3;
    }
    let frame_outline = preview.resolution.map(|_| Outline::new(Val::Px(2.0), Val::ZERO, Color::srgb(0.25, 0.75, 1.0)));
    match (frame_outline, outline) {
        (Some(wanted), Some(mut outline)) => {
            if *outline != wanted {
                *outline = wanted;
            }
        }
        (Some(wanted), None) => {
            commands.entity(tree).insert(wanted);
        }
        (None, Some(_)) => {
            commands.entity(tree).remove::<Outline>();
        }
        (None, None) => {}
    }
}

/// The frame of the selected widget and, in selection mode, the veil that
/// intercepts clicks.
fn update_highlight(
    mut preview: ResMut<UiPreviewState>,
    widgets: Query<(&UiWidget, &UiGlobalTransform, &ComputedNode)>,
    mut nodes: Query<&mut Node>,
    mut editor: Option<ResMut<oxide_remote::editor::EditorState>>,
    mut commands: Commands,
) {
    let root = preview.root;
    let target = root.zip(preview.selected.clone()).and_then(|(root, path)| {
        widgets.iter().find(|(w, ..)| w.root == root && w.path == path && w.item.is_none()).map(|(_, t, c)| (t.translation, c.size, c.inverse_scale_factor))
    });
    match (target, preview.highlight) {
        (Some((center, size, inverse)), highlight) => {
            let top_left = (center - size * 0.5) * inverse;
            let size = size * inverse;
            let node = Node {
                position_type: PositionType::Absolute,
                left: Val::Px(top_left.x - 2.0),
                top: Val::Px(top_left.y - 2.0),
                width: Val::Px(size.x + 4.0),
                height: Val::Px(size.y + 4.0),
                border: UiRect::all(Val::Px(2.0)),
                ..default()
            };
            match highlight.and_then(|h| nodes.get_mut(h).ok()) {
                Some(mut current) => {
                    if *current != node {
                        *current = node;
                    }
                }
                None => {
                    let entity = commands
                        .spawn((
                            Name::new("UI Preview highlight"),
                            node,
                            BorderColor::all(Color::srgb(0.25, 0.75, 1.0)),
                            BackgroundColor(Color::srgba(0.25, 0.75, 1.0, 0.08)),
                            GlobalZIndex(layers::PREVIEW + 2),
                            Pickable::IGNORE,
                            crate::root::UiOverlay,
                        ))
                        .id();
                    preview.highlight = Some(entity);
                }
            }
        }
        (None, Some(highlight)) => {
            commands.entity(highlight).try_despawn();
            preview.highlight = None;
        }
        (None, None) => {}
    }
    let want_blocker = root.is_some() && preview.select_mode;
    // The veil stops the clicks of the interface; those that choose objects of the level do not go through it.
    if let Some(editor) = &mut editor
        && editor.picks_widgets != want_blocker
    {
        editor.picks_widgets = want_blocker;
    }
    match (want_blocker, preview.blocker) {
        (true, None) => {
            let entity = commands
                .spawn((
                    Name::new("UI Preview select"),
                    Node { position_type: PositionType::Absolute, width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
                    GlobalZIndex(layers::PREVIEW + 1),
                    BackgroundColor(Color::NONE),
                    crate::root::UiOverlay,
                ))
                .id();
            preview.blocker = Some(entity);
        }
        (false, Some(blocker)) => {
            commands.entity(blocker).try_despawn();
            preview.blocker = None;
        }
        _ => {}
    }
}

/// In selection mode: the click picks the widget under the cursor.
fn pick_on_click(
    mut preview: ResMut<UiPreviewState>,
    mouse: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    widgets: Query<(&UiWidget, &UiGlobalTransform, &ComputedNode, &InheritedVisibility)>,
) {
    if !preview.select_mode || !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let Some(root) = preview.root else { return };
    let Ok(window) = windows.single() else { return };
    let Some(cursor) = window.physical_cursor_position() else { return };
    if let Some(path) = pick_in(widgets.iter().map(|(w, t, c, v)| (w, t.translation, c.size, v.get())), root, cursor) {
        preview.selected = Some(path.clone());
        preview.picked = Some(format_widget_path(&path));
    }
}

/// The deepest widget of `root` under the point (physical pixels).
pub fn pick_in<'a>(
    widgets: impl Iterator<Item = (&'a UiWidget, Vec2, Vec2, bool)>,
    root: Entity,
    point: Vec2,
) -> Option<Vec<usize>> {
    widgets
        .filter(|(w, _, size, visible)| w.root == root && *visible && w.item.is_none() && size.x > 0.0 && size.y > 0.0)
        .filter(|(_, center, size, _)| {
            let min = *center - *size * 0.5;
            let max = *center + *size * 0.5;
            point.x >= min.x && point.y >= min.y && point.x <= max.x && point.y <= max.y
        })
        .max_by_key(|(w, ..)| w.path.len())
        .map(|(w, ..)| w.path.clone())
}

/// `oxide.ui.pick`: the preview widget under a point.
pub fn pick(world: &mut World, point: Vec2) -> Option<(Vec<usize>, String)> {
    let root = world.resource::<UiPreviewState>().root?;
    let mut query = world.query::<(&UiWidget, &UiGlobalTransform, &ComputedNode, &InheritedVisibility)>();
    let path = pick_in(query.iter(world).map(|(w, t, c, v)| (w, t.translation, c.size, v.get())), root, point)?;
    let mut ids = world.query::<&UiWidget>();
    let id = ids.iter(world).find(|w| w.root == root && w.path == path).map(|w| w.id.clone()).unwrap_or_default();
    Some((path, id))
}
