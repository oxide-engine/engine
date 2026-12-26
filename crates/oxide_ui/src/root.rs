//! UI roots: a `.oxui` document staged.
//!
//! [`UiRoot`] is a data component (it is saved in scenes, the editor adds it
//! with Add > UI Root). The `bevy_ui` node tree is a separate entity
//! ([`UiTree`]) that is rebuilt when the document or the theme change (hot
//! reload) and disappears with the root. Roots with [`UiScreen`] are
//! screens: they open one on top of another (`Open` action), the one below
//! hides, `Close` goes back.

use bevy::prelude::*;
use oxide_gameplay::player::{LocalPlayer, PlayerState};
use oxide_gameplay::split_screen::PlayerView;
use oxide_protocol::ui::{UiDocument, WidgetKind};

use crate::assets::{UiContent, UiDocumentAsset, UiThemeAsset};

/// Default layers (`GlobalZIndex`) of the roots.
pub mod layers {
    /// UI in the world (health bars).
    pub const WORLD: i32 = -100;
    /// HUD.
    pub const HUD: i32 = 0;
    /// Menus and screens.
    pub const SCREEN: i32 = 100;
    /// Editor preview: above everything.
    pub const PREVIEW: i32 = 10_000;
    /// Dropdown lists: above their root.
    pub const POPUP: i32 = 1_000_000;
}

/// A UI document on stage.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Clone)]
#[require(UiRootState)]
pub struct UiRoot {
    /// Path of the `.oxui` in the Content.
    pub document: String,
    /// Draw order among roots (higher is on top). See [`layers`].
    pub layer: i32,
    pub visible: bool,
}

impl Default for UiRoot {
    fn default() -> Self {
        Self { document: String::new(), layer: layers::HUD, visible: true }
    }
}

impl UiRoot {
    pub fn new(document: impl Into<String>) -> Self {
        Self { document: document.into(), ..default() }
    }

    pub fn with_layer(mut self, layer: i32) -> Self {
        self.layer = layer;
        self
    }
}

/// A screen (menu): it receives focus, answers the back key, and
/// closes with `Close`. `opened_by` is the screen that opened it: it
/// hides while that one stays open and resumes when it closes.
#[derive(Component, Clone, Debug, Default)]
pub struct UiScreen {
    pub opened_by: Option<Entity>,
}

/// A root whose buttons are only for the mouse: it never takes the keys, which
/// stay with the game (Space, the arrows). For controls drawn over the game
/// that have keys of their own.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct UiMouseOnly;

/// Whose this root is, when several people play at this machine: it is drawn in their part
/// of the window, and `player:` in its document is them. The HUD has one for each by itself.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiPlayer(pub Entity);

/// A screen covered by another opened on top.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiCovered;

/// Working state of a root (not saved).
#[derive(Component, Default)]
pub struct UiRootState {
    pub handle: Handle<UiDocumentAsset>,
    pub loaded_path: String,
    pub theme: Option<(String, Handle<UiThemeAsset>)>,
    /// The current node tree.
    pub tree: Option<Entity>,
    /// To rebuild.
    pub dirty: bool,
    /// Last error (syntax, styles): the tree stays the previous one.
    pub error: Option<String>,
    /// The built document.
    pub document: Option<UiDocument>,
    /// Document to show in place of the file (editor preview).
    pub override_document: Option<UiDocument>,
    /// Language of this root's texts (preview); `None`: the game's.
    pub language: Option<String>,
    /// Widgets that can have focus.
    pub focusable: usize,
    /// Creation order: at equal layer the last screen wins.
    pub order: u64,
    /// Hidden by the editor preview.
    pub hidden_by_preview: bool,
    /// Hidden because the level is being edited in the editor (outside
    /// Play only the roots placed in the scene count).
    pub hidden_by_editor: bool,
}

impl UiRootState {
    /// Hidden for the preview or for the editor.
    pub fn suppressed(&self) -> bool {
        self.hidden_by_preview || self.hidden_by_editor
    }
}

/// The entity with a root's nodes.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiTree {
    pub root: Entity,
}

/// A widget of the document, on its node's entity.
#[derive(Component, Clone, Debug)]
pub struct UiWidget {
    pub root: Entity,
    pub tree: Entity,
    /// Address in the document (indices of the children).
    pub path: Vec<usize>,
    pub id: String,
    pub kind: WidgetKind,
    /// In lists generated from data: the path of the element (`SaveStatus.slots[2]`).
    pub item: Option<String>,
}

/// Counter for [`UiRootState::order`].
#[derive(Resource, Default)]
pub(crate) struct RootOrder(pub u64);

pub trait UiCommandsExt {
    /// Opens a screen (menu) above the others.
    fn open_screen(&mut self, document: impl Into<String>) -> EntityCommands<'_>;
    /// Sets a document as the HUD (without focus, below the screens).
    fn spawn_hud(&mut self, document: impl Into<String>) -> EntityCommands<'_>;
}

impl UiCommandsExt for Commands<'_, '_> {
    fn open_screen(&mut self, document: impl Into<String>) -> EntityCommands<'_> {
        let document = document.into();
        let mut screen = self.spawn((Name::new(format!("UI {document}")), UiRoot::new(document).with_layer(layers::SCREEN), UiScreen::default()));
        screen.queue(over_the_other_screens);
        screen
    }

    fn spawn_hud(&mut self, document: impl Into<String>) -> EntityCommands<'_> {
        let document = document.into();
        self.spawn((Name::new(format!("UI {document}")), UiRoot::new(document).with_layer(layers::HUD)))
    }
}

/// The last screen that is opened is the one that is seen, also over those that were opened by
/// a button of another one.
fn over_the_other_screens(mut screen: EntityWorldMut) {
    let id = screen.id();
    screen.world_scope(|world| {
        let mut screens = world.query_filtered::<(Entity, &UiRoot), With<UiScreen>>();
        let highest = screens.iter(world).filter(|(other, _)| *other != id).map(|(_, root)| root.layer).max();
        if let (Some(highest), Some(mut root)) = (highest, world.get_mut::<UiRoot>(id)) {
            root.layer = root.layer.max(highest + 1);
        }
    });
}

pub(crate) fn plugin(app: &mut App) {
    app.register_type::<UiRoot>()
        .init_resource::<RootOrder>()
        .add_systems(
            PostUpdate,
            (load_documents, watch_assets, cleanup, crate::build::build_dirty, editor_visibility, update_tree_visibility, target_camera)
                .chain()
                .in_set(crate::UiSystems::Build),
        );
}

/// Documents to load (new roots or with a changed path).
fn load_documents(
    mut roots: Query<(&UiRoot, &mut UiRootState), Changed<UiRoot>>,
    content: Res<UiContent>,
    server: Res<AssetServer>,
    mut order: ResMut<RootOrder>,
) {
    for (root, mut state) in &mut roots {
        if state.order == 0 {
            order.0 += 1;
            state.order = order.0;
        }
        if root.document != state.loaded_path {
            state.loaded_path.clone_from(&root.document);
            state.handle = if root.document.is_empty() { Handle::default() } else { server.load(content.resolve(&root.document)) };
            state.dirty = true;
        }
    }
}

/// Documents and themes reloaded: the roots that use them are rebuilt.
fn watch_assets(
    mut documents: MessageReader<AssetEvent<UiDocumentAsset>>,
    mut themes: MessageReader<AssetEvent<UiThemeAsset>>,
    mut roots: Query<&mut UiRootState>,
) {
    for event in documents.read() {
        if let AssetEvent::LoadedWithDependencies { id } | AssetEvent::Modified { id } = event {
            for mut state in &mut roots {
                if state.handle.id() == *id {
                    state.dirty = true;
                }
            }
        }
    }
    for event in themes.read() {
        if let AssetEvent::LoadedWithDependencies { id } | AssetEvent::Modified { id } = event {
            for mut state in &mut roots {
                if state.theme.as_ref().is_some_and(|(_, handle)| handle.id() == *id) {
                    state.dirty = true;
                }
            }
        }
    }
}

/// Trees without a root, screens without whoever opened them, screens covered
/// by none.
fn cleanup(
    mut commands: Commands,
    trees: Query<(Entity, &UiTree)>,
    roots: Query<(), With<UiRoot>>,
    screens: Query<(Entity, &UiScreen)>,
    covered: Query<Entity, With<UiCovered>>,
) {
    for (entity, tree) in &trees {
        if !roots.contains(tree.root) {
            commands.entity(entity).despawn();
        }
    }
    for (entity, screen) in &screens {
        if screen.opened_by.is_some_and(|opener| !roots.contains(opener)) {
            commands.entity(entity).despawn();
        }
    }
    for entity in &covered {
        if !screens.iter().any(|(_, s)| s.opened_by == Some(entity)) {
            commands.entity(entity).remove::<UiCovered>();
        }
    }
}

/// In the editor, outside Play, only the scene's roots are seen (with
/// `Transform`, added with Add > UI Root) and the UI Editor preview: menus and
/// HUDs opened by the game's code would cover the level.
fn editor_visibility(
    editor: Option<Res<oxide_remote::editor::EditorState>>,
    mut roots: Query<(&mut UiRootState, Has<Transform>, Has<crate::preview::UiPreviewRoot>)>,
) {
    let editing = editor.is_some_and(|e| !e.playing);
    for (mut state, in_scene, preview) in &mut roots {
        let hide = editing && !in_scene && !preview;
        if state.hidden_by_editor != hide {
            state.hidden_by_editor = hide;
        }
    }
}

fn update_tree_visibility(
    roots: Query<(&UiRoot, &UiRootState, Has<UiCovered>, Option<&crate::world::UiOffscreen>, Option<&UiPlayer>)>,
    views: Query<&PlayerView>,
    players: Query<(Entity, &PlayerState), With<LocalPlayer>>,
    mut trees: Query<(&UiTree, &mut Visibility, &mut GlobalZIndex)>,
) {
    let first = players.iter().min_by_key(|(_, player)| player.number).map(|(entity, _)| entity);
    for (tree, mut visibility, mut z) in &mut trees {
        let Ok((root, state, covered, offscreen, player)) = roots.get(tree.root) else { continue };
        // Without a part of the window of their own, only the first player has a place.
        let seen = player.is_none_or(|player| first.is_none_or(|first| first == player.0) || views.iter().any(|view| view.player == player.0));
        let shown = seen && root.visible && !covered && !state.suppressed() && !offscreen.is_some_and(|o| o.0);
        let wanted = if shown { Visibility::Inherited } else { Visibility::Hidden };
        if *visibility != wanted {
            *visibility = wanted;
        }
        let layer = if state.override_document.is_some() { layers::PREVIEW } else { root.layer };
        if z.0 != layer {
            z.0 = layer;
        }
    }
}

/// A top-level UI node that is not a tree (frames
/// of the preview): it follows the same camera.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiOverlay;

/// The UI goes on the active camera with the highest order that draws into the
/// main window, or on that of the player it is for. Without this, `bevy_ui` picks the camera with the highest order
/// even if it is off: in the editor, in Play, the editor's.
fn target_camera(
    cameras: Query<(Entity, &Camera, &bevy::camera::RenderTarget)>,
    primary: Query<(), With<bevy::window::PrimaryWindow>>,
    trees: Query<(Entity, Option<&UiTargetCamera>, Option<&UiTree>), Or<(With<UiTree>, With<UiOverlay>)>>,
    whose: Query<(Option<&UiPlayer>, Has<crate::world::UiWorldAnchor>)>,
    views: Query<(Entity, &PlayerView)>,
    players: Query<(Entity, &PlayerState), With<LocalPlayer>>,
    editor: Option<Res<oxide_remote::editor::EditorState>>,
    mut commands: Commands,
) {
    // Detached from the game camera (F8) the UI stays on its own.
    if editor.is_some_and(|editor| editor.playing && editor.ejected) {
        return;
    }
    let camera = cameras
        .iter()
        .filter(|(_, camera, target)| {
            camera.is_active
                && match target {
                    bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Primary) => true,
                    bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Entity(window)) => primary.contains(*window),
                    _ => false,
                }
        })
        .max_by_key(|(entity, camera, _)| (camera.order, *entity))
        .map(|(entity, ..)| entity);
    let first = players.iter().min_by_key(|(_, player)| player.number).map(|(player, _)| player);
    for (entity, current, tree) in &trees {
        // What is attached to the world, and of nobody, is seen by the first player: the others
        // have a twin of it (`crate::world`).
        let player = tree.and_then(|tree| whose.get(tree.root).ok()).and_then(|(player, anchored)| player.map(|player| player.0).or(first.filter(|_| anchored)));
        let own = player.and_then(|player| views.iter().find(|(_, view)| view.player == player)).map(|(camera, _)| camera);
        match (own.or(camera), current) {
            (Some(camera), Some(current)) if current.0 == camera => {}
            (Some(camera), _) => {
                commands.entity(entity).insert(UiTargetCamera(camera));
            }
            (None, Some(_)) => {
                commands.entity(entity).remove::<UiTargetCamera>();
            }
            (None, None) => {}
        }
    }
}

/// The screen that receives navigation input: visible, not covered, with
/// activatable widgets, topmost layer (then the most recent), not [`UiMouseOnly`].
pub fn active_screen(world: &mut World) -> Option<Entity> {
    let mut query = world.query_filtered::<(Entity, &UiRoot, &UiRootState, Has<UiCovered>), Without<UiMouseOnly>>();
    query
        .iter(world)
        .filter(|(_, root, state, covered)| {
            root.visible && !covered && !state.suppressed() && state.focusable > 0 && state.tree.is_some()
        })
        .max_by_key(|(_, root, state, _)| {
            (if state.override_document.is_some() { layers::PREVIEW } else { root.layer }, state.order)
        })
        .map(|(entity, ..)| entity)
}

/// The widget with this address in a root.
pub fn widget_at(world: &mut World, root: Entity, path: &[usize]) -> Option<Entity> {
    let mut query = world.query::<(Entity, &UiWidget)>();
    query.iter(world).find(|(_, w)| w.root == root && w.path == path && w.item.is_none()).map(|(e, _)| e)
}

/// The widgets with this `id` (first those of the given root).
pub fn widgets_with_id(world: &mut World, id: &str, root: Option<Entity>) -> Vec<Entity> {
    let mut query = world.query::<(Entity, &UiWidget)>();
    let mut found: Vec<(bool, Entity)> =
        query.iter(world).filter(|(_, w)| w.id == id).map(|(e, w)| (Some(w.root) != root, e)).collect();
    found.sort();
    found.into_iter().map(|(_, e)| e).collect()
}
