//! Radici UI: un documento `.oxui` messo in scena.
//!
//! [`UiRoot`] è un componente di dati (si salva nelle scene, l'editor lo mette
//! con Add > UI Root). L'albero dei nodi di `bevy_ui` è un'entità a parte
//! ([`UiTree`]) che si rifà quando il documento o il tema cambiano (hot
//! reload) e sparisce con la radice. Le radici con [`UiScreen`] sono
//! schermate: si aprono una sopra l'altra (azione `Open`), quella sotto si
//! nasconde, `Close` torna indietro.

use bevy::prelude::*;
use oxide_protocol::ui::{UiDocument, WidgetKind};

use crate::assets::{UiContent, UiDocumentAsset, UiThemeAsset};

/// Strati predefiniti (`GlobalZIndex`) delle radici.
pub mod layers {
    /// UI nel mondo (barre della vita).
    pub const WORLD: i32 = -100;
    /// HUD.
    pub const HUD: i32 = 0;
    /// Menu e schermate.
    pub const SCREEN: i32 = 100;
    /// Anteprima dell'editor: sopra tutto.
    pub const PREVIEW: i32 = 10_000;
    /// Tendine dei dropdown: sopra la loro radice.
    pub const POPUP: i32 = 1_000_000;
}

/// Un documento della UI in scena.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Clone)]
#[require(UiRootState)]
pub struct UiRoot {
    /// Percorso del `.oxui` nel Content.
    pub document: String,
    /// Ordine di disegno fra le radici (più alto sopra). Vedi [`layers`].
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

/// Una schermata (menu): riceve il focus, risponde al tasto indietro, si
/// chiude con `Close`. `opened_by` è la schermata che l'ha aperta: si
/// nasconde finché questa resta aperta e la riprende quando si chiude.
#[derive(Component, Clone, Debug, Default)]
pub struct UiScreen {
    pub opened_by: Option<Entity>,
}

/// Una schermata coperta da un'altra aperta sopra.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiCovered;

/// Stato di lavoro di una radice (non si salva).
#[derive(Component, Default)]
pub struct UiRootState {
    pub handle: Handle<UiDocumentAsset>,
    pub loaded_path: String,
    pub theme: Option<(String, Handle<UiThemeAsset>)>,
    /// L'albero dei nodi attuale.
    pub tree: Option<Entity>,
    /// Da ricostruire.
    pub dirty: bool,
    /// Ultimo errore (sintassi, stili): l'albero resta quello di prima.
    pub error: Option<String>,
    /// Il documento costruito.
    pub document: Option<UiDocument>,
    /// Documento da mostrare al posto del file (anteprima dell'editor).
    pub override_document: Option<UiDocument>,
    /// Lingua dei testi di questa radice (anteprima); `None`: quella del gioco.
    pub language: Option<String>,
    /// Widget che possono avere il focus.
    pub focusable: usize,
    /// Ordine di creazione: a parità di strato vince l'ultima schermata.
    pub order: u64,
    /// Nascosta dall'anteprima dell'editor.
    pub hidden_by_preview: bool,
    /// Nascosta perché si sta modificando il livello nell'editor (fuori dal
    /// Play contano solo le radici messe nella scena).
    pub hidden_by_editor: bool,
}

impl UiRootState {
    /// Nascosta per l'anteprima o per l'editor.
    pub fn suppressed(&self) -> bool {
        self.hidden_by_preview || self.hidden_by_editor
    }
}

/// L'entità con i nodi di una radice.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiTree {
    pub root: Entity,
}

/// Un widget del documento, sull'entità del suo nodo.
#[derive(Component, Clone, Debug)]
pub struct UiWidget {
    pub root: Entity,
    pub tree: Entity,
    /// Indirizzo nel documento (indici dei figli).
    pub path: Vec<usize>,
    pub id: String,
    pub kind: WidgetKind,
    /// Nelle liste generate dai dati: il percorso dell'elemento (`SaveStatus.slots[2]`).
    pub item: Option<String>,
}

/// Contatore per [`UiRootState::order`].
#[derive(Resource, Default)]
pub(crate) struct RootOrder(pub u64);

pub trait UiCommandsExt {
    /// Apre una schermata (menu) sopra le altre.
    fn open_screen(&mut self, document: impl Into<String>) -> EntityCommands<'_>;
    /// Mette un documento come HUD (senza focus, sotto le schermate).
    fn spawn_hud(&mut self, document: impl Into<String>) -> EntityCommands<'_>;
}

impl UiCommandsExt for Commands<'_, '_> {
    fn open_screen(&mut self, document: impl Into<String>) -> EntityCommands<'_> {
        let document = document.into();
        self.spawn((Name::new(format!("UI {document}")), UiRoot::new(document).with_layer(layers::SCREEN), UiScreen::default()))
    }

    fn spawn_hud(&mut self, document: impl Into<String>) -> EntityCommands<'_> {
        let document = document.into();
        self.spawn((Name::new(format!("UI {document}")), UiRoot::new(document).with_layer(layers::HUD)))
    }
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

/// Documenti da caricare (radici nuove o col percorso cambiato).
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

/// Documenti e temi ricaricati: le radici che li usano si rifanno.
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

/// Alberi senza radice, schermate senza chi le ha aperte, schermate coperte
/// da nessuno.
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

/// Nell'editor, fuori dal Play, si vedono solo le radici della scena (con
/// `Transform`, messe con Add > UI Root) e l'anteprima del UI Editor: menu e
/// HUD aperti dal codice del gioco coprirebbero il livello.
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
    roots: Query<(&UiRoot, &UiRootState, Has<UiCovered>, Option<&crate::world::UiOffscreen>)>,
    mut trees: Query<(&UiTree, &mut Visibility, &mut GlobalZIndex)>,
) {
    for (tree, mut visibility, mut z) in &mut trees {
        let Ok((root, state, covered, offscreen)) = roots.get(tree.root) else { continue };
        let shown = root.visible && !covered && !state.suppressed() && !offscreen.is_some_and(|o| o.0);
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

/// Un nodo di primo livello della UI che non è un albero (riquadri
/// dell'anteprima): segue la stessa camera.
#[derive(Component, Clone, Copy, Debug)]
pub struct UiOverlay;

/// La UI va sulla camera attiva con l'ordine più alto che disegna nella
/// finestra principale. Senza, `bevy_ui` sceglie la camera con l'ordine più
/// alto anche se spenta: nell'editor, in Play, quella dell'editor.
fn target_camera(
    cameras: Query<(Entity, &Camera, &bevy::camera::RenderTarget)>,
    primary: Query<(), With<bevy::window::PrimaryWindow>>,
    roots: Query<(Entity, Option<&UiTargetCamera>), Or<(With<UiTree>, With<UiOverlay>)>>,
    editor: Option<Res<oxide_remote::editor::EditorState>>,
    mut commands: Commands,
) {
    // Staccati dalla camera del gioco (F8) la UI resta sulla sua.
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
    for (entity, current) in &roots {
        match (camera, current) {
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

/// La schermata che riceve l'input di navigazione: visibile, non coperta, con
/// widget attivabili, strato più alto (poi la più recente).
pub fn active_screen(world: &mut World) -> Option<Entity> {
    let mut query = world.query::<(Entity, &UiRoot, &UiRootState, Has<UiCovered>)>();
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

/// Il widget con questo indirizzo in una radice.
pub fn widget_at(world: &mut World, root: Entity, path: &[usize]) -> Option<Entity> {
    let mut query = world.query::<(Entity, &UiWidget)>();
    query.iter(world).find(|(_, w)| w.root == root && w.path == path && w.item.is_none()).map(|(e, _)| e)
}

/// I widget con questo `id` (prima quelli della radice data).
pub fn widgets_with_id(world: &mut World, id: &str, root: Option<Entity>) -> Vec<Entity> {
    let mut query = world.query::<(Entity, &UiWidget)>();
    let mut found: Vec<(bool, Entity)> =
        query.iter(world).filter(|(_, w)| w.id == id).map(|(e, w)| (Some(w.root) != root, e)).collect();
    found.sort();
    found.into_iter().map(|(_, e)| e).collect()
}
