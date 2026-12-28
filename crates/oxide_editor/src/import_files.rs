//! Files from outside the project into `Content`: dropped from Explorer on
//! the Content Browser, picked with its Import button, or `content.import
//! files=[…]` from the CLI. The files are copied (never moved), then the
//! usual import of the project turns them into assets.
//!
//! - A file goes into the folder, renamed if the name is taken.
//! - A folder is copied whole, with its subfolders.
//! - A `.gltf` with its own buffers and images goes into a folder of its own,
//!   with the files it names, so their relative paths still work.
//! - An `.fbx` becomes a `.glb` with the same name: the game reads glTF only.
//! - A picture that is not a PNG or a JPEG (WebP, BMP, GIF, TIFF, TGA) becomes a `.png`.
//! - Files the engine does not use (`.txt`, licences…) are left out.
//! - On request a model becomes one model per object ([`split_model`]), as
//!   the usual import with Combine Meshes off.
//! - Each file can bring its import settings ([`ItemSettings`]): the Import
//!   dialog (`crate::import_dialog`) chooses them before the copy.

use anyhow::{Context as _, Result};
use oxide_project::{AssetKind, GltfSettings, TextureSettings};
use std::path::{Path, PathBuf};

/// The settings a file gets on its way in: the Import dialog and
/// `content.import` fill them. Each applies to the kinds it fits.
#[derive(Clone, Debug, PartialEq)]
pub struct ItemSettings {
    /// Models: pivot, size, axes, virtual geometry (Facet), collision…
    pub gltf: GltfSettings,
    /// Models: one model per object.
    pub split: bool,
    /// Textures: role and maximum side.
    pub texture: TextureSettings,
}

impl Default for ItemSettings {
    fn default() -> Self {
        Self { gltf: GltfSettings::for_new_model(), split: false, texture: TextureSettings::default() }
    }
}

/// A file or folder from outside, with its settings.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportItem {
    pub source: PathBuf,
    pub settings: ItemSettings,
}

impl ImportItem {
    pub fn new(source: PathBuf) -> Self {
        Self { source, settings: ItemSettings::default() }
    }

    /// What the file becomes: an FBX is a model, a folder is `None`.
    pub fn kind(&self) -> Option<AssetKind> {
        source_kind(&self.source)
    }

    /// A model that can become one model per object (GLB, or FBX which comes in as GLB).
    pub fn can_split(&self) -> bool {
        !self.source.is_dir() && matches!(split(&self.file_name()).1.to_ascii_lowercase().as_str(), "glb" | "fbx")
    }

    /// The file has settings to choose on the way in.
    pub fn has_settings(&self) -> bool {
        matches!(self.kind(), Some(AssetKind::Gltf | AssetKind::Texture))
    }

    pub fn file_name(&self) -> String {
        self.source.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default()
    }
}

/// The kind of asset a file from outside becomes; `None` for a folder or a
/// file the engine does not use.
pub fn source_kind(source: &Path) -> Option<AssetKind> {
    if source.is_dir() {
        return None;
    }
    let file = source.file_name()?.to_string_lossy().to_string();
    if is_fbx(&file) {
        Some(AssetKind::Gltf)
    } else if oxide_import::picture::becomes_png(&file) {
        Some(AssetKind::Texture)
    } else {
        AssetKind::from_path(&file)
    }
}

/// What a copy did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Copied {
    /// Content paths of the assets copied (`models/chair.glb`).
    pub assets: Vec<String>,
    /// Files left out: the engine does not use them.
    pub skipped: Vec<PathBuf>,
    /// FBX files whose textures could not come along: (FBX file, textures).
    pub missing_textures: Vec<(String, Vec<String>)>,
}

/// One GLB per object of the GLB at `path` (a content path), in the folder
/// `<name>/` next to it. Answers the folder and the new content paths.
pub fn split_model(content: &Path, path: &str) -> Result<(String, Vec<String>)> {
    if !path.to_ascii_lowercase().ends_with(".glb") {
        anyhow::bail!("only GLB files can be split (an FBX comes in as GLB)");
    }
    let file = content.join(path);
    let bytes = std::fs::read(&file).with_context(|| format!("cannot read {path}"))?;
    let parts = oxide_import::objects::split_glb(&bytes)?;
    let parent = file.parent().context("a file without a folder")?;
    let stem = split(&file.file_name().context("a file without a name")?.to_string_lossy()).0.to_owned();
    let dir = parent.join(unique(parent, &stem, ""));
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let mut paths = Vec::new();
    for (name, bytes) in parts {
        let out = dir.join(format!("{name}.glb"));
        std::fs::write(&out, bytes).with_context(|| format!("cannot write {}", out.display()))?;
        paths.push(content_path(out.strip_prefix(content)?));
    }
    Ok((content_path(dir.strip_prefix(content)?), paths))
}

/// Copies `sources` into `Content/<folder>`.
pub fn copy_into_content(content: &Path, folder: &str, sources: &[PathBuf]) -> Result<Copied> {
    let folder = folder.trim_matches('/');
    let target = if folder.is_empty() { content.to_path_buf() } else { content.join(folder) };
    std::fs::create_dir_all(&target).with_context(|| format!("cannot create {}", target.display()))?;
    let mut copied = Copied::default();
    for source in sources {
        // Already in Content: nothing to copy, it is an asset already.
        if let Ok(inside) = source.strip_prefix(content) {
            copied.assets.push(content_path(inside));
            continue;
        }
        if source.is_dir() {
            let name = source.file_name().context("a folder without a name")?.to_string_lossy().to_string();
            let dir = target.join(unique(&target, &name, ""));
            copy_dir(source, &dir, content, false, &mut copied)?;
        } else {
            copy_file(source, &target, content, &mut copied)?;
        }
    }
    Ok(copied)
}

fn content_path(relative: &Path) -> String {
    relative.to_string_lossy().replace('\\', "/")
}

/// A name not taken in `dir`: `chair.glb`, `chair2.glb`… (`extension` empty
/// for a folder).
fn unique(dir: &Path, stem: &str, extension: &str) -> String {
    let name = |index: usize| {
        let stem = if index == 1 { stem.to_owned() } else { format!("{stem}{index}") };
        if extension.is_empty() { stem } else { format!("{stem}.{extension}") }
    };
    (1..).map(name).find(|candidate| !dir.join(candidate).exists()).unwrap_or_else(|| name(1))
}

fn split(file: &str) -> (&str, &str) {
    match file.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, extension),
        _ => (file, ""),
    }
}

fn copy_file(source: &Path, target: &Path, content: &Path, copied: &mut Copied) -> Result<()> {
    let file = source.file_name().context("a file without a name")?.to_string_lossy().to_string();
    if is_fbx(&file) {
        let destination = target.join(unique(target, split(&file).0, "glb"));
        convert_fbx(source, &destination, copied)?;
        copied.assets.push(content_path(destination.strip_prefix(content)?));
        return Ok(());
    }
    if oxide_import::picture::becomes_png(&file) {
        let destination = target.join(unique(target, split(&file).0, "png"));
        convert_picture(source, &destination)?;
        copied.assets.push(content_path(destination.strip_prefix(content)?));
        return Ok(());
    }
    let Some(kind) = AssetKind::from_path(&file) else {
        copied.skipped.push(source.to_path_buf());
        return Ok(());
    };
    let (stem, extension) = split(&file);
    // A glTF that names other files: in a folder of its own, with them.
    if kind == AssetKind::Gltf && extension.eq_ignore_ascii_case("gltf") {
        let companions = gltf_files(source)?;
        if !companions.is_empty() {
            let dir = target.join(unique(target, stem, ""));
            std::fs::create_dir_all(&dir)?;
            let destination = dir.join(&file);
            std::fs::copy(source, &destination).with_context(|| format!("cannot copy {}", source.display()))?;
            let base = source.parent().unwrap_or(Path::new("."));
            for relative in companions {
                let from = base.join(&relative);
                let to = dir.join(&relative);
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(&from, &to).with_context(|| format!("{file} names {relative}, which cannot be copied"))?;
            }
            copied.assets.push(content_path(destination.strip_prefix(content)?));
            return Ok(());
        }
    }
    let destination = target.join(unique(target, stem, extension));
    std::fs::copy(source, &destination).with_context(|| format!("cannot copy {}", source.display()))?;
    copied.assets.push(content_path(destination.strip_prefix(content)?));
    Ok(())
}

fn copy_dir(source: &Path, destination: &Path, content: &Path, model: bool, copied: &mut Copied) -> Result<()> {
    std::fs::create_dir_all(destination)?;
    let mut entries: Vec<_> = std::fs::read_dir(source)?.filter_map(|entry| entry.ok()).collect();
    entries.sort_by_key(|entry| entry.file_name());
    // The images of a glTF, next to it or in a folder below, keep the name it calls them by.
    let model = model || entries.iter().any(|entry| split(&entry.file_name().to_string_lossy()).1.eq_ignore_ascii_case("gltf"));
    for entry in entries {
        let path = entry.path();
        let to = destination.join(entry.file_name());
        if path.is_dir() {
            copy_dir(&path, &to, content, model, copied)?;
        } else if is_fbx(&entry.file_name().to_string_lossy()) {
            let to = to.with_extension("glb");
            convert_fbx(&path, &to, copied)?;
            copied.assets.push(content_path(to.strip_prefix(content)?));
        } else if !model && oxide_import::picture::becomes_png(&entry.file_name().to_string_lossy()) {
            let to = destination.join(unique(destination, split(&entry.file_name().to_string_lossy()).0, "png"));
            convert_picture(&path, &to)?;
            copied.assets.push(content_path(to.strip_prefix(content)?));
        } else {
            // Inside a folder every file comes along: a glTF's buffers and
            // images are not assets of their own but it needs them.
            std::fs::copy(&path, &to).with_context(|| format!("cannot copy {}", path.display()))?;
            match AssetKind::from_path(&entry.file_name().to_string_lossy()) {
                Some(_) => copied.assets.push(content_path(to.strip_prefix(content)?)),
                None => copied.skipped.push(path),
            }
        }
    }
    Ok(())
}

/// Pictures the engine has no asset for (WebP, BMP, TGA...) come in as PNG.
fn convert_picture(source: &Path, destination: &Path) -> Result<()> {
    let bytes = std::fs::read(source).with_context(|| format!("cannot read {}", source.display()))?;
    let png = oxide_import::picture::to_png(&bytes).with_context(|| source.display().to_string())?;
    std::fs::write(destination, png).with_context(|| format!("cannot write {}", destination.display()))
}

fn is_fbx(file: &str) -> bool {
    split(file).1.eq_ignore_ascii_case("fbx")
}

fn convert_fbx(source: &Path, destination: &Path, copied: &mut Copied) -> Result<()> {
    let converted = oxide_import::fbx::to_glb(source)?;
    if !converted.missing.is_empty() {
        let name = source.file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default();
        copied.missing_textures.push((name, converted.missing));
    }
    std::fs::write(destination, converted.glb).with_context(|| format!("cannot write {}", destination.display()))
}

/// The relative files a `.gltf` names (buffers, images), without `data:` URIs.
fn gltf_files(gltf: &Path) -> Result<Vec<String>> {
    let text = std::fs::read_to_string(gltf).with_context(|| format!("cannot read {}", gltf.display()))?;
    let json: serde_json::Value = serde_json::from_str(&text).with_context(|| format!("{} is not a valid glTF", gltf.display()))?;
    let mut files = Vec::new();
    for list in ["buffers", "images"] {
        for item in json.get(list).and_then(|value| value.as_array()).into_iter().flatten() {
            let Some(uri) = item.get("uri").and_then(|uri| uri.as_str()) else { continue };
            if uri.starts_with("data:") || uri.contains("://") {
                continue;
            }
            let uri = percent_decode(uri);
            if !files.contains(&uri) {
                files.push(uri);
            }
        }
    }
    Ok(files)
}

/// `my%20texture.png` → `my texture.png` (glTF URIs are percent-encoded).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(Ok(hex)) = bytes.get(index + 1..index + 3).map(std::str::from_utf8)
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Copies the files into `Content/<folder>` of the open project, each with
/// its own settings, imports them and shows the first one in the Content
/// Browser. Says what happened in a toast. Answers the content paths of the
/// new assets. The settings go into the asset registry before the first
/// import, so each file comes in already set.
pub fn import_items(items: Vec<ImportItem>, folder: String, cx: &mut gpui::App) -> Result<Copied> {
    use crate::i18n::{tr, trf};
    use crate::toasts::Toast;
    let state = crate::project::ProjectState::global(cx);
    let content = state.read(cx).current.as_ref().map(|open| open.content_dir()).context("no project is open")?;
    let mut copied = Copied::default();
    // (content path, settings) of what came in.
    let mut presets: Vec<(String, ItemSettings)> = Vec::new();
    for item in &items {
        let one = match copy_into_content(&content, &folder, std::slice::from_ref(&item.source)) {
            Ok(one) => one,
            Err(err) => {
                Toast::error(tr("Import failed")).text(format!("{err:#}")).show(cx);
                return Err(err);
            }
        };
        let mut assets = Vec::new();
        for asset in one.assets {
            if item.settings.split && asset.to_ascii_lowercase().ends_with(".glb") {
                match split_model(&content, &asset) {
                    Ok((_, parts)) => {
                        let _ = std::fs::remove_file(content.join(&asset));
                        assets.extend(parts);
                        continue;
                    }
                    // A single object, or a file that cannot be split: it stays whole.
                    Err(_) => {}
                }
            }
            assets.push(asset);
        }
        if item.settings != ItemSettings::default() {
            presets.extend(assets.iter().map(|asset| (asset.clone(), item.settings.clone())));
        }
        copied.assets.extend(assets);
        copied.skipped.extend(one.skipped);
        copied.missing_textures.extend(one.missing_textures);
    }
    if !copied.skipped.is_empty() {
        let names: Vec<String> = copied.skipped.iter().filter_map(|path| path.file_name()).map(|name| name.to_string_lossy().to_string()).collect();
        Toast::warning(trf("Left out {count} files the engine does not use", &[("count", &names.len())])).text(names.join(", ")).show(cx);
    }
    for (fbx, textures) in &copied.missing_textures {
        Toast::warning(trf("{file}: textures not found", &[("file", fbx)]))
            .text(trf("{file} names {textures}, but they are neither inside it nor next to it. Put them next to the FBX and import it again, or build a material with your textures.", &[("file", fbx), ("textures", &textures.join(", "))]))
            .show(cx);
    }
    if copied.assets.is_empty() {
        if copied.skipped.is_empty() {
            Toast::info(tr("Nothing to import")).show(cx);
        }
        return Ok(copied);
    }
    let first = copied.assets[0].clone();
    let reason = if copied.assets.len() == 1 { trf("Import {path}", &[("path", &first)]) } else { trf("Import {count} files", &[("count", &copied.assets.len())]) };
    state.update(cx, |state, cx| state.reveal(&first, cx));
    // An import already running writes the registry when it ends: the
    // settings go in after it, then the import of the new files starts.
    cx.spawn(async move |cx| {
        loop {
            let busy = cx.update(|cx| crate::project::ProjectState::global(cx).read(cx).busy.is_some());
            if !busy {
                break;
            }
            cx.background_executor().timer(std::time::Duration::from_millis(100)).await;
        }
        cx.update(|cx| {
            for (asset, settings) in &presets {
                let result = oxide_project::AssetRegistry::preset(&content, asset, |meta| apply_settings(meta, asset, settings));
                crate::asset_actions::report(result.map(|_| ()), tr("Cannot set the import settings"), cx);
            }
            crate::project::ProjectState::global(cx).update(cx, |state, cx| state.import_all(reason.to_string(), cx));
        });
    })
    .detach();
    Toast::success(if copied.assets.len() == 1 { trf("Imported {path}", &[("path", &first)]) } else { trf("Imported {count} files", &[("count", &copied.assets.len())]) }).show(cx);
    Ok(copied)
}

/// Writes the settings that fit the kind of `asset` into its registry entry.
fn apply_settings(meta: &mut oxide_project::AssetMeta, asset: &str, settings: &ItemSettings) {
    match AssetKind::from_path(asset) {
        Some(AssetKind::Gltf) => {
            let gltf = meta.gltf.get_or_insert_with(GltfSettings::default);
            let wanted = &settings.gltf;
            if wanted.pivot.is_some() {
                gltf.pivot = wanted.pivot;
            }
            if wanted.virtual_geometry.is_some() {
                gltf.virtual_geometry = wanted.virtual_geometry;
                gltf.alpha_blend_as_mask = wanted.alpha_blend_as_mask;
                gltf.ignore_vertex_colors = wanted.ignore_vertex_colors;
            }
            gltf.scale = wanted.scale.or(gltf.scale);
            gltf.axes = wanted.axes.or(gltf.axes);
            gltf.turn = wanted.turn.or(gltf.turn);
            gltf.animations = wanted.animations.or(gltf.animations);
            gltf.materials = wanted.materials.or(gltf.materials);
            gltf.normals = wanted.normals.or(gltf.normals);
            gltf.smoothing_angle = wanted.smoothing_angle.or(gltf.smoothing_angle);
            gltf.tangents = wanted.tangents.or(gltf.tangents);
            gltf.collision = wanted.collision.clone();
        }
        Some(AssetKind::Texture) => {
            let texture = meta.texture.get_or_insert_with(TextureSettings::default);
            if settings.texture.role.is_some() {
                texture.role = settings.texture.role;
            }
            if settings.texture.max_size.is_some() {
                texture.max_size = settings.texture.max_size;
            }
            if settings.texture.virtual_texture.is_some() {
                texture.virtual_texture = settings.texture.virtual_texture;
            }
        }
        _ => {}
    }
}

/// Files from outside on their way in: the Import dialog when one of them
/// has settings to choose, otherwise straight in. `split` is the starting
/// choice for models ("Import as Separate Objects").
pub fn choose_and_import(sources: Vec<PathBuf>, folder: String, split: bool, cx: &mut gpui::App) {
    let items: Vec<ImportItem> =
        sources.into_iter().map(|source| ImportItem { settings: ItemSettings { split, ..Default::default() }, source }).collect();
    if items.iter().any(ImportItem::has_settings) {
        crate::import_dialog::open(items, folder, cx);
    } else {
        let _ = import_items(items, folder, cx);
    }
}

/// The Import button: a window to pick files, then the Import dialog for `folder`.
pub fn pick_and_import(folder: String, cx: &mut gpui::App) {
    pick_and_import_with(folder, false, cx)
}

/// [`pick_and_import`], with one model per object chosen when `split`.
pub fn pick_and_import_with(folder: String, split: bool, cx: &mut gpui::App) {
    let answer = cx.prompt_for_paths(gpui::PathPromptOptions {
        files: true,
        directories: false,
        multiple: true,
        prompt: Some(crate::i18n::tr("Import")),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = answer.await else { return };
        if paths.is_empty() {
            return;
        }
        cx.update(|cx| choose_and_import(paths, folder, split, cx));
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oxide-import-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn files_folders_and_gltf_with_their_files() {
        let root = scratch("copy");
        let outside = root.join("outside");
        let content = root.join("Content");
        std::fs::create_dir_all(outside.join("textures")).unwrap();
        std::fs::create_dir_all(&content).unwrap();
        std::fs::write(outside.join("chair.glb"), b"glb").unwrap();
        std::fs::write(outside.join("readme.txt"), b"text").unwrap();
        std::fs::write(outside.join("scene.bin"), b"bin").unwrap();
        std::fs::write(outside.join("textures/wood grain.png"), b"png").unwrap();
        std::fs::write(
            outside.join("scene.gltf"),
            r#"{ "buffers": [{ "uri": "scene.bin" }], "images": [{ "uri": "textures/wood%20grain.png" }, { "uri": "data:image/png;base64,AAAA" }] }"#,
        )
        .unwrap();

        let copied = copy_into_content(&content, "models", &[outside.join("chair.glb"), outside.join("readme.txt"), outside.join("scene.gltf")]).unwrap();
        assert_eq!(copied.assets, vec!["models/chair.glb".to_owned(), "models/scene/scene.gltf".to_owned()]);
        assert_eq!(copied.skipped, vec![outside.join("readme.txt")]);
        assert!(content.join("models/scene/scene.bin").is_file());
        assert!(content.join("models/scene/textures/wood grain.png").is_file());

        // A name already taken gets a number; a file already in Content is not copied.
        let again = copy_into_content(&content, "models", &[outside.join("chair.glb"), content.join("models/chair.glb")]).unwrap();
        assert_eq!(again.assets, vec!["models/chair2.glb".to_owned(), "models/chair.glb".to_owned()]);

        // A folder comes whole.
        let folder = copy_into_content(&content, "", &[outside.join("textures")]).unwrap();
        assert_eq!(folder.assets, vec!["textures/wood grain.png".to_owned()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn other_pictures_come_in_as_png() {
        let root = scratch("pictures");
        let (outside, content) = (root.join("outside"), root.join("Content"));
        std::fs::create_dir_all(outside.join("birds")).unwrap();
        std::fs::create_dir_all(outside.join("model/maps")).unwrap();
        std::fs::create_dir_all(&content).unwrap();
        // The smallest BMP: one pixel of 24 bits.
        let mut bmp = b"BM\x3a\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x01\0\0\0\x01\0\0\0\x01\0\x18\0".to_vec();
        bmp.resize(54, 0);
        bmp.extend([30, 60, 200, 0]);
        for file in ["wall.bmp", "birds/gull.BMP", "model/maps/wood.bmp"] {
            std::fs::write(outside.join(file), &bmp).unwrap();
        }
        std::fs::write(outside.join("model/chair.gltf"), "{}").unwrap();
        assert_eq!(source_kind(&outside.join("wall.bmp")), Some(AssetKind::Texture));

        let copied = copy_into_content(&content, "", &[outside.join("wall.bmp"), outside.join("birds"), outside.join("model")]).unwrap();
        assert_eq!(copied.assets, ["wall.png", "birds/gull.png", "model/chair.gltf"]);
        assert!(std::fs::read(content.join("wall.png")).unwrap().starts_with(b"\x89PNG"));
        assert!(content.join("model/maps/wood.bmp").is_file(), "a glTF calls its images by name");

        // Not a picture at all: the import says so and leaves nothing behind.
        std::fs::write(outside.join("page.webp"), "<html>403</html>").unwrap();
        let error = format!("{:#}", copy_into_content(&content, "", &[outside.join("page.webp")]).unwrap_err());
        assert!(error.contains("a web page"), "{error}");
        assert!(!content.join("page.png").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
