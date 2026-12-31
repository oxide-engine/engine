//! What is done with the Content Browser assets: create them, duplicate them,
//! rename them, send them to the Recycle Bin. The interface is in
//! `panels/content_browser.rs` and in [`crate::create_asset`].

use crate::i18n::{tr, trf};
use crate::material;
use crate::project::{OpenProject, ProjectState, file_name, parent_folder};
use crate::session::Session;
use crate::toasts::Toast;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail};
use gpui::{App, PromptButton, PromptLevel, Window};
use oxide_project::{AssetKind, AssetRegistry};
use std::path::{Path, PathBuf};

/// The assets the editor knows how to create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewAsset {
    Level,
    Material,
    MaterialInstance,
    MaterialFunction,
    Effect,
    Animation,
    Ui,
    Theme,
    Locale,
    Script,
    /// A Live patch: a `.ox` file with a `patch` (`docs/live.md`).
    Patch,
    /// A weather preset (`.oxweather`, `docs/weather.md`).
    WeatherPreset,
    /// A climate for the forecast (`.oxclimate`).
    Climate,
    /// How the AI finds the best place (`.oxquery`, `docs/ai.md`).
    AiQuery,
    /// Objects to place many times (`.oxactor`, `docs/actors.md`).
    Actor,
    /// Where things go in a level (`.oxproc`, `docs/procedural.md`).
    ProceduralGraph,
    /// A document of an add-on (`docs/addons.md`).
    Addon(&'static NewDocument),
}

/// What the manifest of an add-on says of a type of document.
#[derive(Debug, PartialEq, Eq)]
pub struct NewDocument {
    pub addon: &'static str,
    /// The type, with `.oxdoc`.
    pub extension: &'static str,
    pub kind: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub default_name: &'static str,
    pub icon: &'static str,
    pub color: u32,
}

impl NewAsset {
    /// Those of the editor, then those of the add-ons that are on.
    pub fn all() -> impl Iterator<Item = Self> {
        Self::OWN.into_iter().chain(crate::addons::document::new_documents().into_iter().map(Self::Addon))
    }

    /// The icon and its color.
    pub fn look(self) -> (&'static str, u32) {
        use crate::panels::content_browser::{kind_color, kind_icon_name};
        match self {
            Self::Patch => ("live", kind_color(self.kind())),
            Self::Addon(document) => (document.icon, document.color),
            _ => (kind_icon_name(self.kind()), kind_color(self.kind())),
        }
    }

    const OWN: [Self; 16] = [
        Self::Level,
        Self::Actor,
        Self::ProceduralGraph,
        Self::Script,
        Self::Patch,
        Self::Material,
        Self::MaterialInstance,
        Self::MaterialFunction,
        Self::Effect,
        Self::Animation,
        Self::Ui,
        Self::Theme,
        Self::Locale,
        Self::WeatherPreset,
        Self::Climate,
        Self::AiQuery,
    ];

    pub fn kind(self) -> AssetKind {
        match self {
            Self::Level => AssetKind::Scene,
            Self::Material => AssetKind::Material,
            Self::MaterialInstance => AssetKind::MaterialInstance,
            Self::MaterialFunction => AssetKind::MaterialFunction,
            Self::Effect => AssetKind::Effect,
            Self::Animation => AssetKind::AnimGraph,
            Self::Ui => AssetKind::Ui,
            Self::Theme => AssetKind::UiTheme,
            Self::Locale => AssetKind::Locale,
            Self::Script | Self::Patch => AssetKind::Script,
            Self::WeatherPreset => AssetKind::WeatherPreset,
            Self::Climate => AssetKind::Climate,
            Self::AiQuery => AssetKind::AiQuery,
            Self::Actor => AssetKind::Actor,
            Self::ProceduralGraph => AssetKind::ProceduralGraph,
            Self::Addon(_) => AssetKind::AddonDocument,
        }
    }

    /// Name and a line of explanation.
    pub fn describe(self) -> (&'static str, &'static str) {
        match self {
            Self::Level => ("Level", "A new place to build: it starts with a sky, its sun and a camera."),
            Self::Script => ("Tarsia Script", "Gameplay behavior, states and tasks (.ox)."),
            Self::Patch => ("Live Patch", "Turns the music, the clock and the controllers into values for the scene (.ox)."),
            Self::Material => ("Material", "How a surface looks, built by connecting nodes."),
            Self::MaterialInstance => ("Material Instance", "A variation of a material: same nodes, different colors and values."),
            Self::MaterialFunction => ("Material Function", "A group of nodes to reuse in several materials."),
            Self::Effect => ("Particle Effect", "Sparks, smoke, fire, rain."),
            Self::Animation => ("Animation State Machine", "Which animation a character plays, and when it changes."),
            Self::Ui => ("User Interface", "Menus, health bars and everything drawn on the screen."),
            Self::Theme => ("UI Theme", "Colors, fonts and styles shared by the interfaces of the game."),
            Self::Locale => ("Language", "The texts of the game in one language."),
            Self::WeatherPreset => ("Weather Preset", "Clouds, rain, snow, dust, wind and storms: a weather the Sky can show."),
            Self::Climate => ("Climate", "Which weather each season brings, for a weather that changes by itself."),
            Self::AiQuery => (oxide_protocol::ai::QUERY_LABEL, "Finds the best place for a character: cover, a way around the enemy, where to come back into the game."),
            Self::Actor => (oxide_protocol::actors::LABEL, "Objects made once and placed many times: change the actor and all of them change."),
            Self::ProceduralGraph => ("Procedural Graph", "Woods, rocks, lamps along a road: rules, made by connecting nodes, that fill an area of the level."),
            Self::Addon(document) => (document.name, document.description),
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Level => "scn.ron",
            Self::Material => "oxmat",
            Self::MaterialInstance => "oxmatinst",
            Self::MaterialFunction => "oxmatfn",
            Self::Effect => "oxfx",
            Self::Animation => "oxanim",
            Self::Ui => "oxui",
            Self::Theme => "oxtheme",
            Self::Locale => "oxloc",
            Self::Script | Self::Patch => "ox",
            Self::WeatherPreset => "oxweather",
            Self::Climate => "oxclimate",
            Self::AiQuery => oxide_protocol::ai::QUERY_EXTENSION,
            Self::Actor => oxide_protocol::actors::EXTENSION,
            Self::ProceduralGraph => oxide_procedural::EXTENSION,
            Self::Addon(document) => document.extension,
        }
    }

    pub fn default_name(self) -> &'static str {
        match self {
            Self::Level => "NewLevel",
            Self::Material => "NewMaterial",
            Self::MaterialInstance => "NewMaterialInstance",
            Self::MaterialFunction => "NewFunction",
            Self::Effect => "NewEffect",
            Self::Animation => "NewAnimation",
            Self::Ui => "NewInterface",
            Self::Theme => "NewTheme",
            Self::Locale => "NewLanguage",
            Self::Script => "NewScript",
            Self::Patch => "NewPatch",
            Self::WeatherPreset => "NewWeather",
            Self::Climate => "NewClimate",
            Self::AiQuery => "NewQuery",
            Self::Actor => "NewActor",
            Self::ProceduralGraph => "NewGraph",
            Self::Addon(document) => document.default_name,
        }
    }

    /// `clips`: the animations of the chosen character, for a state machine.
    fn text(self, name: &str, parent: Option<&str>, clips: &[String]) -> Result<String> {
        Ok(match self {
            Self::Level => include_str!("../assets/new/level.scn.ron").to_owned(),
            Self::Script => format!(
                "component {} {{\n    /// Movement speed.\n    @range(0.0..20.0) @unit(\"m/s\")\n    speed: float = 3.0\n\n    initial state Idle {{\n        wait tick\n    }}\n}}\n",
                component_name(name)
            ),
            Self::Patch => format!(
                "/// What this patch does.\npatch {} {{\n    /// The kick of the music, 0..1.\n    signal kick = audio.bus(\"Music\").band(Low).follow(attack: 5ms, release: 160ms)\n    /// Turns once every 16 beats, 0..1.\n    signal turn = clock.phase(16.0)\n\n    // Write a signal into a field of the scene, for example:\n    // bind Light(\"Wash\").intensity <- 2000.0 + kick * 8000.0\n    // bind Entity(\"Core\").material.emissive <- hsv(turn, 0.85, 1.0) * kick\n}}\n",
                component_name(name)
            ),
            Self::Material => material::new_asset_text(material::NewAsset::Material, None).context("no material")?,
            Self::MaterialFunction => material::new_asset_text(material::NewAsset::Function, None).context("no function")?,
            Self::MaterialInstance => {
                let parent = parent.context(tr("Choose the material this instance comes from"))?;
                material::new_asset_text(material::NewAsset::Instance, Some(parent)).context("no instance")?
            }
            Self::Effect => include_str!("../assets/new/effect.oxfx").to_owned(),
            Self::Animation => {
                let character = parent.context(tr("Choose the character to animate"))?;
                crate::panels::anim_edit::new_graph(character, clips)?
            }
            Self::Ui => crate::ui_editor::new_document().to_ron() + "\n",
            Self::Theme => include_str!("../../oxide_ui/builtin/ui/theme.oxtheme").to_owned(),
            Self::Locale => include_str!("../assets/new/language.oxloc").to_owned(),
            Self::WeatherPreset => oxide_weather_core::WeatherPreset { name: name.to_string(), ..Default::default() }.to_ron() + "\n",
            Self::Actor => crate::actors::new_text(name, parent),
            Self::ProceduralGraph => oxide_procedural::Graph::example().to_ron(),
            Self::Addon(document) => crate::addons::document::new_text(document),
            Self::AiQuery => oxide_protocol::ai::AiQuery::example().to_ron() + "\n",
            Self::Climate => {
                let mut climate = oxide_weather_core::engine_climate("temperate").context("no climate")?;
                climate.name = name.to_string();
                climate.to_ron() + "\n"
            }
        })
    }
}

/// The name of the component of a new script called `file`: the file name in
/// PascalCase (`player_controller` → `PlayerController`), `NewBehavior` when
/// nothing usable is left.
pub fn component_name(file: &str) -> String {
    let mut name = String::new();
    for word in file.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            name.push(first.to_ascii_uppercase());
            name.extend(chars);
        }
    }
    if name.chars().next().is_none_or(|c| !c.is_ascii_alphabetic()) { "NewBehavior".to_owned() } else { name }
}

/// `level.scn.ron` → (`level`, `scn.ron`); `walk.text2anim.oxdoc` → (`walk`, `text2anim.oxdoc`).
pub fn split_extension(name: &str) -> (&str, &str) {
    if let Some(kind) = oxide_protocol::addon::document_type(name) {
        let stem = name.len() - oxide_protocol::addon::DOCUMENT_EXTENSION.len() - kind.len() - 2;
        return (&name[..stem], &name[stem + 1..]);
    }
    if name.to_ascii_lowercase().ends_with(".scn.ron") {
        return (&name[..name.len() - 8], &name[name.len() - 7..]);
    }
    name.rsplit_once('.').unwrap_or((name, ""))
}

pub(crate) fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_owned() } else { format!("{folder}/{name}") }
}

pub(crate) fn open(cx: &App) -> Result<PathBuf> {
    Ok(ProjectState::global(cx).read(cx).current.as_ref().context(tr("No project open"))?.content_dir())
}

/// Is the name written by the user fine for a file?
pub fn check_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("{}", tr("Type a name"));
    }
    if name.ends_with('.') || name.chars().any(|c| c.is_control() || r#"\/:*?"<>|#"#.contains(c)) {
        bail!("{}", tr("The name has characters that cannot be used"));
    }
    Ok(())
}

/// Are name, folder and everything else fine? Otherwise, why not.
pub fn check_new(what: NewAsset, folder: &str, name: &str, parent: Option<&str>, cx: &App) -> Result<()> {
    check_name(name)?;
    match what {
        NewAsset::MaterialInstance if parent.is_none() => bail!("{}", tr("Choose the material this instance comes from")),
        NewAsset::Animation if parent.is_none() => bail!("{}", tr("Choose the character to animate")),
        _ => {}
    }
    if open(cx)?.join(folder).join(format!("{name}.{}", what.extension())).exists() {
        bail!("{}", tr("There is already an asset with this name"));
    }
    Ok(())
}

/// Creates the asset and opens it as soon as the import has seen it.
pub fn create(what: NewAsset, folder: &str, name: &str, parent: Option<&str>, cx: &mut App) -> Result<String> {
    check_new(what, folder, name, parent, cx)?;
    let path = join(folder, &format!("{name}.{}", what.extension()));
    let (content, clips) = {
        let project = ProjectState::global(cx).read(cx).current.as_ref().context(tr("No project open"))?;
        let character = parent.and_then(|parent| project.record(parent));
        (project.content_dir(), character.map(|record| record.animations.iter().map(|clip| clip.name.clone()).collect()).unwrap_or_default())
    };
    let clips: Vec<String> = clips;
    let text = what.text(name, parent, &clips)?;
    std::fs::create_dir_all(content.join(folder))?;
    std::fs::write(content.join(&path), text)?;
    ProjectState::global(cx).update(cx, |state, cx| {
        state.folder = folder.to_owned();
        state.clear_filters();
        state.selected = Some(path.clone());
        state.open_when_imported = Some(crate::project::OpenWhenImported { path: path.clone(), ask: true });
        state.import_all(trf("New {path}", &[("path", &path)]), cx);
    });
    Ok(path)
}

/// Opens an asset in its editor; a scene in the level.
pub fn open_asset(path: &str, cx: &mut App) {
    if AssetKind::from_path(path) == Some(AssetKind::Scene) {
        crate::panels::asset_document::open_scene_in_level(path, cx);
        return;
    }
    // A terrain is edited in the level.
    if AssetKind::from_path(path) == Some(AssetKind::Terrain) {
        Workspace::global(cx).update(cx, |workspace, cx| workspace.show_panel(crate::panels::PanelKind::Landscape, cx));
        return;
    }
    // Outside the event: the document is created in the main window, which
    // might be the one being updated.
    let (path, workspace) = (path.to_owned(), Workspace::global(cx));
    cx.defer(move |cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_asset_document(path, cx);
        })
    });
}

/// A copy next to the original, with the same import settings.
pub fn duplicate(path: &str, cx: &mut App) -> Result<String> {
    let source = open(cx)?.join(path);
    let dir = source.parent().context("no folder")?.to_owned();
    let (stem, extension) = split_extension(file_name(path));
    let name = material::unique_name(&dir, stem, extension);
    let copy = dir.join(&name);
    std::fs::copy(&source, &copy)?;
    for (from, to) in companions(&source, &copy) {
        copy_whole(&from, &to)?;
    }
    // Another asset: same import settings, its own GUID.
    let copy_path = join(parent_folder(path).unwrap_or_default(), &name);
    AssetRegistry::duplicate(&open(cx)?, path, &copy_path)?;
    let path = copy_path;
    ProjectState::global(cx).update(cx, |state, cx| {
        state.selected = Some(path.clone());
        state.import_all(trf("New {path}", &[("path", &path)]), cx);
    });
    Ok(path)
}

/// The files and folders that go with an asset: where they are and where they would be
/// under the other name.
pub(crate) fn companions(from: &Path, to: &Path) -> Vec<(PathBuf, PathBuf)> {
    let data = |path: &Path| oxide_project::companions(&path.to_string_lossy()).into_iter().map(PathBuf::from);
    data(from).zip(data(to)).filter(|(from, _)| from.exists()).collect()
}

/// Copies a file, or a folder with the files in it.
fn copy_whole(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_file() {
        return std::fs::copy(from, to).map(|_| ());
    }
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        copy_whole(&entry.path(), &to.join(entry.file_name()))?;
    }
    Ok(())
}

/// The texts of an asset that name others by their path: its file and, for a large world, its
/// tiles. Paths from Content.
fn texts_of(content: &Path, path: &str) -> Vec<String> {
    let tiles = if AssetKind::from_path(path) == Some(AssetKind::Scene) { oxide_project::companion_files(content, path) } else { Vec::new() };
    [path.to_owned()].into_iter().chain(tiles).collect()
}

/// The text of an asset, with that of the tiles of a large world after it.
pub(crate) fn whole_text(content: &Path, path: &str) -> Option<String> {
    let mut texts = texts_of(content, path).into_iter().filter_map(|text| std::fs::read_to_string(content.join(text)).ok());
    let first = texts.next()?;
    Some(texts.fold(first, |all, text| all + &text))
}

/// Whether the text of an asset names another.
pub(crate) fn names(content: &Path, path: &str, other: &str) -> bool {
    texts_of(content, path).iter().any(|text| std::fs::read_to_string(content.join(text)).is_ok_and(|text| mentions(&text, other)))
}

/// The asset at `path`, whose text named the old paths of what moved, names the new ones.
/// Returns whether something changed.
pub(crate) fn rewrite_paths(content: &Path, path: &str, moved: &[(String, String)]) -> std::io::Result<bool> {
    let mut changed = false;
    for text in texts_of(content, path) {
        let file = content.join(text);
        let before = std::fs::read_to_string(&file)?;
        let after = follow_moves(&before, moved);
        if after != before {
            std::fs::write(&file, after)?;
            changed = true;
        }
    }
    Ok(changed)
}

/// An instance next to its material, with the material's name.
pub fn create_instance(parent: &str, cx: &mut App) -> Result<String> {
    let folder = parent_folder(parent).unwrap_or_default().to_owned();
    let stem = format!("{}_Inst", split_extension(file_name(parent)).0);
    let what = NewAsset::MaterialInstance;
    let file = material::unique_name(&open(cx)?.join(&folder), &stem, what.extension());
    create(what, &folder, split_extension(&file).0, Some(parent), cx)
}

/// Who names this asset: other assets and the game code.
pub fn users(project: &OpenProject, path: &str) -> Vec<String> {
    let mut users = project.record(path).map(|record| project.used_by(record)).unwrap_or_default();
    let content = project.content_dir();
    for record in project.db.assets.values().filter(|record| record.path != path && is_text(record.kind)) {
        if names(&content, &record.path, path) {
            users.push(record.path.clone());
        }
    }
    if let Ok(game) = &project.game_dir {
        source_files(&game.join("src"), &mut |file, text| {
            if mentions(text, path) {
                users.push(file.strip_prefix(game).unwrap_or(file).to_string_lossy().replace('\\', "/"));
            }
        });
    }
    users.sort();
    users.dedup();
    users
}

/// The engine's text formats (levels, materials, scripts, UI…) name paths
/// in their text. glTFs don't: they use relative names, known to the database.
pub(crate) fn is_text(kind: AssetKind) -> bool {
    kind.is_text()
}

/// `text` with every quoted mention of `from` (`"from"`, `"from#part"`) pointing to `to`.
pub(crate) fn rewrite_path(text: &str, from: &str, to: &str) -> String {
    text.replace(&format!("\"{from}\""), &format!("\"{to}\"")).replace(&format!("\"{from}#"), &format!("\"{to}#"))
}

/// `text` with every mention of the moved assets, (from, to), pointing to
/// where they are now.
pub(crate) fn follow_moves(text: &str, moved: &[(String, String)]) -> String {
    moved.iter().fold(text.to_owned(), |text, (from, to)| if mentions(&text, from) { rewrite_path(&text, from, to) } else { text })
}

/// A terrain keeps in the game what was sculpted and not saved: its level is
/// saved before the terrain changes path, and loaded again. Every other asset
/// changes path under an open level without touching the rest of it.
pub(crate) fn needs_level_reload(path: &str) -> bool {
    AssetKind::from_path(path) == Some(AssetKind::Terrain)
}

/// After assets were moved outside the editor (Explorer, git), the text
/// assets that named the old paths name the new ones. Returns the files
/// rewritten. Runs on the scan thread.
pub fn fix_moved_references(content: &Path, db: &oxide_project::AssetDatabase, moved: &[(String, String)]) -> Vec<String> {
    let mut fixed = Vec::new();
    if moved.is_empty() {
        return fixed;
    }
    for record in db.assets.values().filter(|record| is_text(record.kind)) {
        if rewrite_paths(content, &record.path, moved).unwrap_or(false) {
            fixed.push(record.path.clone());
        }
    }
    fixed
}

/// `"path"` or `"path#part"` in quotes.
pub(crate) fn mentions(text: &str, path: &str) -> bool {
    text.contains(&format!("\"{path}\"")) || text.contains(&format!("\"{path}#"))
}

fn source_files(dir: &Path, visit: &mut dyn FnMut(&Path, &str)) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            source_files(&path, visit);
        } else if path.extension().is_some_and(|extension| extension == "rs")
            && let Ok(text) = std::fs::read_to_string(&path)
        {
            visit(&path, &text);
        }
    }
}

/// Asks for confirmation and sends the asset to the Recycle Bin.
pub fn ask_delete(path: String, window: &mut Window, cx: &mut App) {
    let Some(users) = ProjectState::global(cx).read(cx).current.as_ref().map(|project| users(project, &path)) else { return };
    let detail = if users.is_empty() {
        tr("Nothing in the project uses it. You can restore it from the Recycle Bin.").to_string()
    } else {
        const SHOWN: usize = 8;
        let mut names = users.iter().take(SHOWN).map(|user| format!("• {user}")).collect::<Vec<_>>().join("\n");
        if users.len() > SHOWN {
            names.push_str(&trf("\n…and {count} more", &[("count", &(users.len() - SHOWN))]));
        }
        trf("It is used by:\n{names}\n\nThey will miss it. You can restore it from the Recycle Bin.", &[("names", &names)])
    };
    let answer = window.prompt(
        PromptLevel::Warning,
        &trf("Delete {name}?", &[("name", &file_name(&path))]),
        Some(&detail),
        &[PromptButton::ok(tr("Delete")), PromptButton::cancel(tr("Cancel"))],
        cx,
    );
    cx.spawn(async move |cx| {
        if let Ok(0) = answer.await {
            cx.update(|cx| report(delete(&path, cx), tr("Cannot delete the asset"), cx));
        }
    })
    .detach();
}

/// Sends the asset and its companion file to the Windows Recycle Bin. A
/// Recycle Bin error arrives later, with a notice.
pub fn delete(path: &str, cx: &mut App) -> Result<()> {
    let source = open(cx)?.join(path);
    // The next scan drops it from the asset registry.
    // First the tab: its text must not be able to rewrite the file.
    crate::panels::asset_document::discard_draft(path);
    Workspace::global(cx).update(cx, |workspace, cx| workspace.close_asset_document(path, cx));
    let data = oxide_project::companions(&source.to_string_lossy()).into_iter().map(PathBuf::from);
    let files: Vec<PathBuf> = [source].into_iter().chain(data).filter(|file| file.exists()).collect();
    let path = path.to_owned();
    let level = Session::global(cx).read(cx).scene_path.clone().filter(|level| files.first() == Some(level));
    // Outside the interface thread: with a busy disk the Recycle Bin can
    // take a long time, and the editor would freeze.
    let recycled = cx.background_executor().spawn(async move { crate::win32::recycle(&files) });
    cx.spawn(async move |cx| {
        let recycled = recycled.await;
        cx.update(|cx| {
            if recycled.is_ok() {
                ProjectState::global(cx).update(cx, |state, cx| {
                    if state.selected.as_deref() == Some(&path) {
                        state.selected = None;
                    }
                    state.start_level_moved(&path, None, cx);
                    state.import_all(trf("{path} deleted", &[("path", &path)]), cx);
                });
                if level.is_some() {
                    Session::global(cx).update(cx, |session, cx| session.scene_file_deleted(cx));
                }
            }
            report(recycled, tr("Cannot delete the asset"), cx);
        });
    })
    .detach();
    Ok(())
}

/// Renames an asset, and the name in whoever uses it.
pub fn rename(path: &str, name: &str, cx: &mut App) -> Result<String> {
    let name = name.trim();
    let (stem, extension) = split_extension(file_name(path));
    if name == stem {
        return Ok(path.to_owned());
    }
    check_name(name)?;
    let content = open(cx)?;
    let new_path = join(parent_folder(path).unwrap_or_default(), &format!("{name}.{extension}"));
    let (from, to) = (content.join(path), content.join(&new_path));
    if to.exists() && !new_path.eq_ignore_ascii_case(path) {
        bail!("{}", tr("There is already an asset with this name"));
    }
    if crate::panels::asset_document::is_dirty(path) {
        bail!("{}", tr("Save the asset first"));
    }
    let users = ProjectState::global(cx).read(cx).current.as_ref().map(|project| users(project, path)).unwrap_or_default();
    let session = Session::global(cx);
    let level = session.read(cx).scene_path.clone();
    let in_level = level.as_ref().is_some_and(|level| users.iter().any(|user| content.join(user) == *level));
    let reload = in_level && needs_level_reload(path);
    if reload && session.read(cx).has_unsaved_changes() {
        bail!("{}", tr("The open level uses this asset: save the level first"));
    }
    if let Some(open) = users.iter().find(|user| crate::panels::asset_document::is_dirty(user)) {
        bail!("{}", trf("{name} uses this asset: save it first", &[("name", &file_name(open))]));
    }
    Workspace::global(cx).update(cx, |workspace, cx| workspace.close_asset_document(path, cx));
    std::fs::rename(&from, &to)?;
    for (from, to) in companions(&from, &to) {
        std::fs::rename(from, to)?;
    }
    // Same asset under a new name: it keeps its GUID and settings.
    AssetRegistry::rename(&content, path, &new_path)?;
    // The game code and the glTFs stay as they were: whoever wrote them changes them.
    let mut left = Vec::new();
    for user in &users {
        let is_text = AssetKind::from_path(user).is_some_and(is_text);
        if !is_text || !rewrite_paths(&content, user, &[(path.to_owned(), new_path.clone())]).unwrap_or(false) {
            left.push(format!("• {user}"));
        }
    }
    if !left.is_empty() {
        Toast::warning(tr("Some files still use the old name")).text(left.join("\n")).show(cx);
    }
    ProjectState::global(cx).update(cx, |state, cx| {
        state.selected = Some(new_path.clone());
        state.start_level_moved(path, Some(new_path.clone()), cx);
        state.import_moved(trf("{path} renamed", &[("path", &path)]), vec![(path.to_owned(), new_path.clone())], cx);
    });
    session.update(cx, |session, cx| {
        if level.as_ref() == Some(&from) {
            session.scene_is_file(to, cx);
        } else if let Some(level) = level.filter(|_| reload) {
            session.load_scene(level, cx);
        }
    });
    Ok(new_path)
}

/// Takes to the asset in the Content Browser: the panel in front, its folder,
/// the asset selected and highlighted.
pub fn show_in_content_browser(path: &str, cx: &mut App) {
    use crate::panels::PanelKind;
    ProjectState::global(cx).update(cx, |state, cx| state.reveal(path, cx));
    let workspace = Workspace::global(cx);
    // At the end of the event: the click may come from a window that needs updating.
    cx.defer(move |cx| {
        workspace.update(cx, |workspace, cx| {
            // The open document covers the scene panels.
            if workspace.active_document().is_some() && workspace.locate(PanelKind::ContentBrowser, cx).is_none_or(|entry| entry.main) {
                workspace.focus_document(None, cx);
            }
            workspace.show_panel_now(PanelKind::ContentBrowser, cx);
        });
    });
}

/// The Content asset a file loaded by the game comes from (an imported
/// texture has another name).
pub fn source_of(path: &str, project: &OpenProject) -> Option<String> {
    if project.record(path).is_some() {
        return Some(path.to_owned());
    }
    let entry = project.manifest.entries.get(path)?;
    project.db.get(entry.source).map(|record| record.path.clone())
}

/// The assets used by the selected entity: first those indicated in its
/// components, then those the game loaded for it.
pub fn assets_of_selected(cx: &App) -> Vec<String> {
    let session = Session::global(cx).read(cx);
    let Some(details) = session.details.as_ref().filter(|details| Some(details.entity) == session.selected) else { return Vec::new() };
    let Some(project) = &ProjectState::global(cx).read(cx).current else { return Vec::new() };
    let mut found = Vec::new();
    for (_, value) in &details.components.values {
        strings(value, &mut |text| {
            if project.record(text).is_some() && !found.iter().any(|path| path == text) {
                found.push(text.to_owned());
            }
        });
    }
    for path in &details.components.assets {
        if let Some(source) = source_of(path, project)
            && !found.contains(&source)
        {
            found.push(source);
        }
    }
    found
}

/// All the texts inside a JSON value.
pub fn strings(value: &serde_json::Value, visit: &mut dyn FnMut(&str)) {
    match value {
        serde_json::Value::String(text) => visit(text),
        serde_json::Value::Array(items) => items.iter().for_each(|item| strings(item, visit)),
        serde_json::Value::Object(fields) => fields.values().for_each(|item| strings(item, visit)),
        _ => {}
    }
}

/// A failed action is visible: it does not only end up in the log.
pub fn report<T>(result: Result<T>, title: impl Into<gpui::SharedString>, cx: &mut App) {
    if let Err(err) = result {
        Toast::error(title).text(format!("{err:#}")).show(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions() {
        assert_eq!(split_extension("arena.scn.ron"), ("arena", "scn.ron"));
        assert_eq!(split_extension("stone.oxmat"), ("stone", "oxmat"));
        assert_eq!(split_extension("v1.2.png"), ("v1.2", "png"));
    }

    #[test]
    fn script_components_are_named_after_the_file() {
        assert_eq!(component_name("Player"), "Player");
        assert_eq!(component_name("player_controller"), "PlayerController");
        assert_eq!(component_name("enemy ai 2"), "EnemyAi2");
        assert_eq!(component_name("2fast"), "NewBehavior");
        assert_eq!(component_name("NewScript"), "NewScript");
    }

    #[test]
    fn names() {
        assert!(check_name("Rock 2").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name("a/b").is_err());
        assert!(check_name("what?").is_err());
    }

    #[test]
    fn only_whole_paths_are_mentions() {
        assert!(mentions(r#"(mesh: "a/rock.glb#Mesh0")"#, "a/rock.glb"));
        assert!(mentions(r#"(material: "a/rock.oxmat")"#, "a/rock.oxmat"));
        assert!(!mentions(r#"(material: "a/rock.oxmatinst")"#, "a/rock.oxmat"));
    }

    #[test]
    fn moved_assets_are_followed_by_the_files_that_name_them() {
        let root = std::env::temp_dir().join(format!("oxide_moved_refs_{}", std::process::id()));
        std::fs::remove_dir_all(&root).ok();
        let project = oxide_project::Project::create(&root, "Moved").unwrap();
        let content = project.content_dir();
        std::fs::create_dir_all(content.join("materials")).unwrap();
        std::fs::write(content.join("materials/rock.oxmat"), "(version: 1, nodes: [])").unwrap();
        std::fs::write(content.join("level.scn.ron"), r#"(a: "materials/rock.oxmat", b: "materials/rock.oxmatinst", c: "materials/rock.oxmat#x")"#).unwrap();
        oxide_project::AssetDatabase::scan(&project).unwrap().0.save(&project).unwrap();
        std::fs::create_dir_all(content.join("stone")).unwrap();
        std::fs::rename(content.join("materials/rock.oxmat"), content.join("stone/rock.oxmat")).unwrap();
        let (db, scan) = oxide_project::AssetDatabase::scan(&project).unwrap();
        assert_eq!(scan.moved, vec![("materials/rock.oxmat".to_owned(), "stone/rock.oxmat".to_owned())]);
        assert_eq!(fix_moved_references(&content, &db, &scan.moved), vec!["level.scn.ron".to_owned()]);
        let level = std::fs::read_to_string(content.join("level.scn.ron")).unwrap();
        assert_eq!(level, r#"(a: "stone/rock.oxmat", b: "materials/rock.oxmatinst", c: "stone/rock.oxmat#x")"#);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn new_assets_are_valid() {
        use oxide_protocol::animation::AnimGraphDef;
        let def = AnimGraphDef::from_ron(&NewAsset::Animation.text("Hero", Some("hero.glb"), &["Idle".into(), "Run".into()]).unwrap()).unwrap();
        assert_eq!(def.validate(), Vec::<String>::new());
        for what in NewAsset::OWN {
            assert_eq!(AssetKind::from_path(&format!("x.{}", what.extension())), Some(what.kind()));
            assert!(!what.text("Rock", Some("a.oxmat"), &["Idle".into()]).unwrap().is_empty());
        }
        let script = NewAsset::Script.text("player_controller", None, &[]).unwrap();
        assert!(script.starts_with("component PlayerController {"), "{script}");
        let patch = NewAsset::Patch.text("stage_lights", None, &[]).unwrap();
        assert!(patch.contains("patch StageLights {"), "{patch}");
        {
        }
    }
}
