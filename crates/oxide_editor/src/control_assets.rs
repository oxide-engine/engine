//! The part of the control API that also works without the editor windows
//! (while the Project Browser is showing): general state,
//! captures, exit, projects (`project.*`) and Content Browser (`content.*`).

use crate::asset_actions::{self, NewAsset};
use crate::content_ops::Item;
use crate::control::{Step, client, short_status};
use crate::i18n::tr;
use crate::project::{self, OpenProject, ProjectState};
use crate::project_browser;
use crate::session::Session;
use crate::undo::Command;
use crate::win32;
use crate::workspace::Workspace;
use anyhow::{Context as _, Result, bail};
use gpui::App;
use oxide_protocol::editing::{SerializedEntities, SpawnAsset};
use oxide_protocol::editor_control::{CONTROL_VERSION, methods};
use oxide_project::{AssetKind, AssetRecord, GltfSettings, SplatAxes, SplatSettings, TextureRole, TextureSettings};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let done = |value: Value| Some(Ok(Step::Done(value)));
    let result = match method {
        methods::HELP => {
            return done(json!({
                "control_version": CONTROL_VERSION,
                "methods": methods::ALL.iter().map(|(name, params)| json!({ "method": name, "params": params })).collect::<Vec<_>>(),
            }));
        }
        methods::STATUS => {
            let mut status = short_status(cx);
            status["project"] = project_status(cx);
            status["project_browser"] = json!(project_browser::window(cx).is_some() && Workspace::try_global(cx).is_none());
            return done(status);
        }
        methods::SCREENSHOT => screenshot(params, cx),
        methods::QUIT => {
            if let Some(workspace) = Workspace::try_global(cx) {
                workspace.update(cx, |workspace, cx| workspace.save_now(cx));
            }
            // It closes after replying.
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                cx.update(|cx| crate::win32::quit(cx));
            })
            .detach();
            return done(json!("quitting"));
        }

        methods::PROJECT_STATUS => Ok(Step::Done(project_status(cx))),
        methods::PROJECT_RECENT => Ok(Step::Done(json!(
            crate::settings::Settings::global(cx)
                .recent_projects
                .iter()
                .map(|recent| json!({
                    "name": recent.name,
                    "path": recent.path,
                    "opened": recent.opened,
                    "exists": oxide_project::project::project_file_in(&recent.path).is_some(),
                }))
                .collect::<Vec<_>>()
        ))),
        methods::PROJECT_OPEN => (|| {
            let path = PathBuf::from(str_param(params, "path")?);
            let game = params.get("game").and_then(Value::as_str).map(PathBuf::from);
            check_unsaved(params, cx)?;
            crate::enter_project(&path, game, cx)?;
            Ok(Step::Done(project_status(cx)))
        })(),
        methods::PROJECT_START_LEVEL => (|| {
            if let Some(path) = params.get("path") {
                let level = match path {
                    Value::Null => None,
                    Value::String(path) => {
                        let path = path.replace('\\', "/");
                        anyhow::ensure!(AssetKind::from_path(&path) == Some(AssetKind::Scene), "{path} is not a level (.scn.ron)");
                        let exists = ProjectState::global(cx).read(cx).current.as_ref().is_some_and(|open| open.content_dir().join(&path).is_file());
                        anyhow::ensure!(exists, "{path} is not in the Content folder");
                        Some(path)
                    }
                    other => anyhow::bail!("path must be a string or null, not {other}"),
                };
                ProjectState::global(cx).update(cx, |state, cx| state.set_start_level(level, cx))?;
            }
            Ok(Step::Done(json!({ "start_level": ProjectState::global(cx).read(cx).start_level() })))
        })(),
        methods::PROJECT_README => crate::readme::to_json(cx).map(Step::Done),
        methods::PROJECT_README_OPEN => (|| {
            match optional_bool(params, "open")? {
                Some(Some(false)) => crate::readme::close(cx),
                _ => crate::readme::open(cx)?,
            }
            Ok(Step::Done(Value::Null))
        })(),
        methods::PROJECT_UPDATE => crate::session::Session::global(cx)
            .update(cx, |session, cx| session.update_project(cx))
            .map(|()| Step::Done(project_status(cx))),
        methods::PROJECT_NEW => (|| {
            let name = str_param(params, "name")?.to_owned();
            check_unsaved(params, cx)?;
            let location = params
                .get("location")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(project_browser::default_location);
            let template = params.get("template").and_then(Value::as_str).map(str::to_owned);
            // A template can be hundreds of megabytes: the editor goes on while it is copied.
            Ok(Step::Finish {
                work: Box::new(move || Ok(json!(project_browser::create_project(&location, &name, template.as_deref())?))),
                finish: Box::new(|root, cx| {
                    let root: PathBuf = serde_json::from_value(root)?;
                    crate::enter_project(&root, None, cx)?;
                    Ok(project_status(cx))
                }),
            })
        })(),
        methods::PROJECT_TEMPLATES => project_browser::templates_json().map(Step::Done),
        methods::SCENE_PRESETS => crate::new_scene::presets_json().map(Step::Done),
        methods::SCENE_NEW => new_scene(params, cx),
        methods::PROJECT_BROWSER => {
            let text = |key: &str| params.get(key).and_then(Value::as_str);
            project_browser::fill_form(text("template"), text("name"), text("location"), cx).map(Step::Done)
        }

        methods::CONTENT_REVEAL => (|| {
            let path = str_param(params, "path")?;
            open_project(ProjectState::global(cx).read(cx).current.as_ref())?.record(path).with_context(|| format!("no asset `{path}`"))?;
            asset_actions::show_in_content_browser(path, cx);
            Ok(Step::Done(json!({ "path": path })))
        })(),
        methods::CONTENT_CREATE => (|| {
            // A Live Patch is a script too (`.ox`), with a `patch` inside: `kind=patch`.
            let named = params.get("kind").and_then(Value::as_str).unwrap_or_default();
            let of_addon = NewAsset::all().find(|what| matches!(what, NewAsset::Addon(document) if document.kind == named));
            let what = if named == "patch" {
                NewAsset::Patch
            } else if let Some(document) = of_addon {
                document
            } else {
                let kind = kind_param(params)?;
                NewAsset::all().find(|what| Some(what.kind()) == kind).context("`kind`: this type cannot be created")?
            };
            let folder = params.get("folder").and_then(Value::as_str).unwrap_or("").trim_matches('/').to_owned();
            if !open_project(ProjectState::global(cx).read(cx).current.as_ref())?.folders().contains(&folder) {
                anyhow::bail!("the folder `{folder}` does not exist");
            }
            let parent = params.get("parent").and_then(Value::as_str);
            let path = asset_actions::create(what, &folder, str_param(params, "name")?, parent, cx)?;
            Ok(Step::Done(json!({ "path": path })))
        })(),
        methods::CONTENT_DUPLICATE => (|| Ok(Step::Done(json!({ "path": asset_actions::duplicate(str_param(params, "path")?, cx)? }))))(),
        methods::CONTENT_RENAME => (|| {
            let (path, name) = (str_param(params, "path")?, str_param(params, "name")?);
            let item = content_item(path, cx)?;
            let renamed = match item {
                Item::Asset(path) => asset_actions::rename(&path, name, cx)?,
                Item::Folder(path) => crate::content_ops::rename_folder(&path, name, cx)?,
            };
            Ok(Step::Done(json!({ "path": renamed })))
        })(),
        methods::CONTENT_DELETE => (|| {
            let items = content_items(params, cx)?;
            let used_by: std::collections::BTreeSet<String> = {
                let state = ProjectState::global(cx).read(cx);
                let open = open_project(state.current.as_ref())?;
                items
                    .iter()
                    .flat_map(|item| match item {
                        Item::Asset(path) => vec![path.clone()],
                        Item::Folder(folder) => open.assets(folder, true, "", None).into_iter().map(|record| record.path.clone()).collect(),
                    })
                    .flat_map(|path| asset_actions::users(open, &path))
                    .filter(|user| !items.iter().any(|item| user == item.path() || user.starts_with(&format!("{}/", item.path()))))
                    .collect()
            };
            crate::content_ops::delete_items(&items, cx)?;
            Ok(Step::Done(json!({ "used_by": used_by })))
        })(),
        methods::MODEL_EDIT_PIVOT => (|| {
            let session = Session::global(cx);
            if params.get("apply").and_then(Value::as_bool) == Some(true) {
                if session.read(cx).pivot_edit.is_none() {
                    bail!("no Edit Pivot in progress: start it with {{ \"entity\": <id> }}");
                }
                session.update(cx, |session, cx| session.apply_pivot_edit(cx));
                return Ok(Step::Done(json!({ "applied": true, "note": "the model is reimported: poll project.status until busy is null" })));
            }
            if params.get("cancel").and_then(Value::as_bool) == Some(true) {
                session.update(cx, |session, cx| session.cancel_pivot_edit(cx));
                return Ok(Step::Done(json!({ "cancelled": true })));
            }
            // The marker jumps: a place of the box, one axis of it, or a vertex.
            use crate::session::pivot::{PivotTarget, Side, axes_from, preset};
            let target = if let Some(name) = params.get("preset").and_then(Value::as_str) {
                Some(PivotTarget::Box(preset(name)?))
            } else if let Some(axis) = params.get("axis").and_then(Value::as_str) {
                let index = match axis {
                    "x" => 0,
                    "y" => 1,
                    "z" => 2,
                    other => bail!("unknown axis {other:?}: use x, y or z"),
                };
                let side = match params.get("side").and_then(Value::as_str).unwrap_or("center") {
                    "min" => Side::Min,
                    "center" => Side::Center,
                    "max" => Side::Max,
                    other => bail!("unknown side {other:?}: use min, center or max"),
                };
                let mut place = [None; 3];
                place[index] = Some(side);
                Some(PivotTarget::Box(place))
            } else if let Some(point) = params.get("snap_vertex") {
                let viewport: [f32; 2] = serde_json::from_value(point.clone()).context("snap_vertex is [x, y] in pixels of the viewport")?;
                let axes = axes_from(params.get("axes").and_then(Value::as_str).unwrap_or(""))?;
                Some(PivotTarget::Vertex { viewport, axes })
            } else {
                None
            };
            if let Some(target) = target {
                if session.read(cx).pivot_edit.is_none() {
                    bail!("no Edit Pivot in progress: start it with {{ \"entity\": <id> }}");
                }
                session.update(cx, |session, cx| session.move_pivot_marker(target, cx));
                return Ok(Step::Done(json!({ "moved": true, "note": "call model.edit_pivot {} and entity.components on the marker to read where it went" })));
            }
            if let Some(entity) = params.get("entity").and_then(Value::as_u64) {
                session.update(cx, |session, cx| session.start_pivot_edit(entity, cx));
                return Ok(Step::Done(json!({ "started": true, "note": "call model.edit_pivot {} to read the marker" })));
            }
            let edit = session.read(cx).pivot_edit.clone();
            Ok(Step::Done(match edit {
                Some(edit) => json!({ "model": edit.model, "path": edit.path, "marker": edit.marker }),
                None => Value::Null,
            }))
        })(),
        methods::CONTENT_SPLIT => (|| {
            let (folder, paths) = crate::content_ops::split_model(str_param(params, "path")?, cx)?;
            Ok(Step::Done(json!({ "folder": folder, "paths": paths })))
        })(),
        methods::CONTENT_CREATE_FOLDER => (|| {
            let parent = params.get("folder").and_then(Value::as_str).unwrap_or("").trim_matches('/').to_owned();
            if !open_project(ProjectState::global(cx).read(cx).current.as_ref())?.folders().contains(&parent) {
                anyhow::bail!("the folder `{parent}` does not exist");
            }
            Ok(Step::Done(json!({ "path": crate::content_ops::create_folder(&parent, str_param(params, "name")?, cx)? })))
        })(),
        methods::CONTENT_MOVE => (|| {
            let items = content_items(params, cx)?;
            let folder = str_param(params, "folder")?.trim_matches('/').to_owned();
            if !open_project(ProjectState::global(cx).read(cx).current.as_ref())?.folders().contains(&folder) {
                anyhow::bail!("the folder `{folder}` does not exist");
            }
            Ok(Step::Done(json!({ "paths": crate::content_ops::move_items(&items, &folder, cx)? })))
        })(),
        methods::CONTENT_LIST => (|| {
            let folder = params.get("folder").and_then(Value::as_str).unwrap_or("").trim_matches('/').to_owned();
            let recursive = params.get("recursive").and_then(Value::as_bool).unwrap_or(false);
            let kind = kind_param(params)?;
            let state = ProjectState::global(cx);
            let (records, subfolders) = {
                let s = state.read(cx);
                let open = open_project(s.current.as_ref())?;
                let records: Vec<AssetRecord> = open.assets(&folder, recursive, "", kind).into_iter().cloned().collect();
                (records, open.subfolders(&folder))
            };
            Ok(Step::Done(json!({
                "folder": folder,
                "folders": subfolders,
                "assets": assets_json(&records, cx),
            })))
        })(),
        methods::CONTENT_SEARCH => (|| {
            let text = str_param(params, "text")?.to_owned();
            let kind = kind_param(params)?;
            let state = ProjectState::global(cx);
            let records: Vec<AssetRecord> = {
                let s = state.read(cx);
                open_project(s.current.as_ref())?.assets("", true, &text, kind).into_iter().cloned().collect()
            };
            Ok(Step::Done(json!({ "text": text, "assets": assets_json(&records, cx) })))
        })(),
        methods::CONTENT_FIND => (|| {
            let text = str_param(params, "text")?.to_owned();
            let kinds = match params.get("kinds").and_then(Value::as_array) {
                Some(list) => list
                    .iter()
                    .map(|key| {
                        let key = key.as_str().context("`kinds` holds kind names")?;
                        project::parse_kind(key).with_context(|| format!("unknown kind {key:?}"))
                    })
                    .collect::<Result<Vec<_>>>()?,
                None => Vec::new(),
            };
            let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(crate::panels::find_in_project::MAX_RESULTS as u64) as usize;
            let project = open_project(ProjectState::global(cx).read(cx).current.as_ref())?.project.clone();
            let hits = oxide_project::AssetDatabase::search(&project, &text, &kinds, limit)?;
            if params.get("show").and_then(Value::as_bool).unwrap_or(false) {
                crate::panels::find_in_project::show(Some(text.clone()), cx);
            }
            let hits: Vec<Value> = hits
                .iter()
                .map(|hit| json!({ "path": hit.path, "kind": project::kind_key(hit.kind), "snippet": hit.snippet, "highlights": hit.highlights.iter().map(|range| [range.start, range.end]).collect::<Vec<_>>() }))
                .collect();
            Ok(Step::Done(json!({ "text": text, "hits": hits })))
        })(),
        methods::CONTENT_INFO => (|| {
            let path = str_param(params, "path")?;
            let state = ProjectState::global(cx);
            let thumbnail = state.update(cx, |state, _| state.thumbnail(path));
            let s = state.read(cx);
            let open = open_project(s.current.as_ref())?;
            let record = open.record(path).with_context(|| format!("no asset {path:?} in Content"))?;
            Ok(Step::Done(info_json(open, record, thumbnail)))
        })(),
        methods::CONTENT_BROWSE => (|| {
            let state = ProjectState::global(cx);
            // `kind`: one type or null (all); `kinds`: several types together.
            let mut kinds: Option<Vec<AssetKind>> = match params.get("kind") {
                Some(Value::Null) => Some(Vec::new()),
                Some(_) => Some(kind_param(params)?.into_iter().collect()),
                None => None,
            };
            if let Some(list) = params.get("kinds").and_then(Value::as_array) {
                let mut parsed = Vec::new();
                for value in list {
                    let one = json!({ "kind": value });
                    parsed.extend(kind_param(&one)?);
                }
                kinds = Some(parsed);
            }
            // `select`: one path or a list, of assets and folders.
            let select: Vec<Item> = match params.get("select") {
                Some(Value::String(_)) | Some(Value::Array(_)) => content_items(&json!({ "paths": params["select"].clone() }), cx)?,
                _ => Vec::new(),
            };
            // `in_level`: only the `.ox` files that run in the open level.
            let in_level = params.get("in_level").and_then(Value::as_bool);
            // `not_committed`: only what git does not have as it is.
            let not_committed = params.get("not_committed").and_then(Value::as_bool);
            let marked = crate::git::ProjectGit::global(cx).read(cx).marked_assets();
            let paths = crate::level_scripts::in_level_paths(cx);
            state.update(cx, |state, cx| {
                state.not_committed = marked;
                if let Some(not_committed) = not_committed {
                    state.not_committed_only = not_committed;
                }
                state.in_level_paths = paths;
                if let Some(in_level) = in_level {
                    state.in_level_only = in_level;
                }
                if let Some(folder) = params.get("folder").and_then(Value::as_str) {
                    state.folder = folder.trim_matches('/').to_owned();
                }
                if let Some(search) = params.get("search").and_then(Value::as_str) {
                    state.search = search.to_owned();
                }
                if let Some(kinds) = kinds {
                    state.kind_filter = kinds;
                }
                match params.get("select") {
                    Some(Value::Null) => state.select(Vec::new(), None, cx),
                    Some(_) => state.select(select.clone(), None, cx),
                    None => {}
                }
                cx.notify();
            });
            let s = state.read(cx);
            Ok(Step::Done(json!({
                "folder": s.folder,
                "search": s.search,
                "kind": s.kind_filter.first().copied().map(project::kind_key),
                "kinds": s.kind_filter.iter().copied().map(project::kind_key).collect::<Vec<_>>(),
                "selected": s.selected,
                "selection": s.selection().iter().map(|item| match item {
                    Item::Asset(path) => json!({ "path": path, "folder": false }),
                    Item::Folder(path) => json!({ "path": path, "folder": true }),
                }).collect::<Vec<_>>(),
                "in_level": s.in_level_only,
                "not_committed": s.not_committed_only,
                "visible": s.visible_assets().len(),
            })))
        })(),
        methods::CONTENT_VIEW => (|| {
            use crate::panels::content_browser::{THUMBNAIL_SIZES, set_thumbnail_size, thumbnail_size};
            if let Some(size) = params.get("thumbnail_size") {
                let size = size.as_f64().filter(|size| size.is_finite() && *size >= 0.).ok_or_else(|| anyhow::anyhow!("thumbnail_size: a number of pixels, 0 for the list"))?;
                set_thumbnail_size(size.round() as u32, cx);
            }
            let size = thumbnail_size(cx);
            Ok(Step::Done(json!({ "thumbnail_size": size, "view": if size == 0 { "list" } else { "tiles" }, "sizes": THUMBNAIL_SIZES })))
        })(),
        methods::CONTENT_IMPORT => (|| {
            let state = ProjectState::global(cx);
            open_project(state.read(cx).current.as_ref())?;
            // `files`: files or folders from outside, copied into `folder`
            // (the open one by default) as a drop from Explorer would.
            if let Some(files) = params.get("files") {
                use crate::import_dialog::ItemChange;
                use crate::import_files::ImportItem;
                // The settings at the top level apply to every file they fit;
                // a file given as an object adds its own.
                let all = ItemChange::from_json(params)?;
                let item = |value: &Value| -> Result<ImportItem> {
                    let (path, own) = match value {
                        Value::String(path) => (path.clone(), None),
                        Value::Object(_) => (
                            value.get("path").and_then(Value::as_str).context("a file given as an object needs \"path\"")?.to_owned(),
                            Some(ItemChange::from_json(value)?),
                        ),
                        _ => bail!("files: paths, or objects with \"path\" and settings"),
                    };
                    let mut item = ImportItem::new(path.into());
                    all.apply(&mut item);
                    if let Some(own) = own {
                        own.apply(&mut item);
                    }
                    Ok(item)
                };
                let items: Vec<ImportItem> = match files {
                    Value::Array(values) => values.iter().map(item).collect::<Result<_>>()?,
                    value => vec![item(value)?],
                };
                let folder = params.get("folder").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| state.read(cx).folder.clone());
                if params.get("dialog").and_then(Value::as_bool).unwrap_or(false) {
                    crate::import_dialog::open(items, folder, cx);
                    return Ok(Step::Done(json!({ "dialog": crate::import_dialog::state(cx) })));
                }
                let copied = crate::import_files::import_items(items, folder, cx)?;
                let missing: Vec<Value> = copied.missing_textures.iter().map(|(file, textures)| json!({ "file": file, "textures": textures })).collect();
                return Ok(Step::Done(json!({ "assets": copied.assets, "missing_textures": missing, "note": "importing: poll project.status until busy is null" })));
            }
            state.update(cx, |state, cx| state.import_all(tr("control API").to_string(), cx));
            Ok(Step::Done(json!("importing: poll project.status until busy is null")))
        })(),
        methods::CONTENT_IMPORT_DIALOG => (|| {
            let settings = params.as_object().is_some_and(|object| object.keys().any(|key| key != "action"));
            let change = if settings { Some(crate::import_dialog::ItemChange::from_json(params)?) } else { None };
            let action = params.get("action").and_then(Value::as_str);
            Ok(Step::Done(crate::import_dialog::control(action, change.as_ref(), cx)?))
        })(),
        methods::CONTENT_REIMPORT => (|| {
            let paths: Vec<String> = match (params.get("path").and_then(Value::as_str), params.get("paths")) {
                (Some(path), _) => vec![path.to_owned()],
                (None, Some(Value::Array(items))) => {
                    items.iter().map(|item| item.as_str().map(str::to_owned).context("paths must be strings")).collect::<Result<_>>()?
                }
                _ => bail!("missing \"path\" or \"paths\""),
            };
            let state = ProjectState::global(cx);
            {
                let s = state.read(cx);
                let open = open_project(s.current.as_ref())?;
                for path in &paths {
                    open.record(path).with_context(|| format!("no asset {path:?} in Content"))?;
                }
            }
            state.update(cx, |state, cx| state.reimport(paths.clone(), cx));
            Ok(Step::Done(json!({ "reimporting": paths })))
        })(),
        methods::CONTENT_SETTINGS => content_settings(params, cx),
        methods::CONTENT_THUMBNAIL => (|| {
            let path = str_param(params, "path")?;
            let state = ProjectState::global(cx);
            let thumbnail = state.update(cx, |state, _| state.thumbnail(path));
            let pending = state.read(cx).thumbnails.pending();
            Ok(Step::Done(json!({ "path": path, "thumbnail": thumbnail, "pending": pending })))
        })(),
        methods::CONTENT_SPAWN => content_spawn(params, cx),
        _ => return None,
    };
    Some(result)
}

fn open_project(open: Option<&OpenProject>) -> Result<&OpenProject> {
    open.context("no project is open: use project.open or project.new")
}

/// The asset or folder at a content path.
fn content_item(path: &str, cx: &App) -> Result<Item> {
    let state = ProjectState::global(cx).read(cx);
    let open = open_project(state.current.as_ref())?;
    Item::resolve(open, path).ok_or_else(|| anyhow::anyhow!("no asset or folder at `{path}`"))
}

/// `path` or `paths` (a string or a list): assets and folders.
fn content_items(params: &Value, cx: &App) -> Result<Vec<Item>> {
    let paths: Vec<&str> = match (params.get("paths"), params.get("path")) {
        (Some(Value::Array(list)), _) => list.iter().map(|path| path.as_str().ok_or_else(|| anyhow::anyhow!("paths: a list of content paths"))).collect::<Result<_>>()?,
        (Some(Value::String(path)), _) | (None, Some(Value::String(path))) => vec![path.as_str()],
        _ => bail!("path or paths required"),
    };
    paths.into_iter().map(|path| content_item(path, cx)).collect()
}

fn str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str> {
    params.get(key).and_then(Value::as_str).with_context(|| format!("missing string parameter {key:?}"))
}

fn kind_param(params: &Value) -> Result<Option<oxide_project::AssetKind>> {
    match params.get("kind").and_then(Value::as_str) {
        Some(key) => Ok(Some(project::parse_kind(key).with_context(|| format!("unknown kind {key:?}: gltf, texture, hdr, buffer"))?)),
        None => Ok(None),
    }
}

/// `None` if missing, `Some(None)` for `null`, `Some(Some(n))` for a number.
fn optional_u32(params: &Value, key: &str) -> Result<Option<Option<u32>>> {
    match params.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(value) => Ok(Some(Some(value.as_u64().with_context(|| format!("{key} must be a number or null"))? as u32))),
    }
}

fn optional_bool(params: &Value, key: &str) -> Result<Option<Option<bool>>> {
    match params.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(value) => Ok(Some(Some(value.as_bool().with_context(|| format!("{key} must be true, false or null"))?))),
    }
}

pub fn project_status(cx: &App) -> Value {
    let state = ProjectState::global(cx);
    let s = state.read(cx);
    let Some(open) = &s.current else { return Value::Null };
    let last = open.last_import.as_ref().map(|last| {
        json!({
            "reason": last.reason,
            "seconds": last.seconds,
            "changed": last.changed,
            "textures_processed": last.textures_processed,
            "textures_cached": last.textures_cached,
            "textures_virtual": last.textures_virtual,
            "gltf_processed": last.gltf_processed,
            "splats_processed": last.splats_processed,
            "lights_merged": last.lights_merged.iter().map(|(path, merge)| json!({
                "path": path, "before": merge.before, "after": merge.after, "cell": merge.cell,
            })).collect::<Vec<_>>(),
            "warnings": last.warnings,
        })
    });
    json!({
        "name": open.project.name(),
        "root": open.project.root,
        "content": open.content_dir(),
        "game_dir": match &open.game_dir { Ok(dir) => json!(dir), Err(_) => Value::Null },
        "game_dir_error": open.game_dir.as_ref().err(),
        "assets": open.db.assets.len(),
        "start_level": open.project.config.game.start_level,
        "show_readme_on_open": s.show_readme_on_open(),
        "imported": open.imported,
        "busy": s.busy.as_ref().map(|(reason, started)| json!({ "reason": reason, "seconds": started.elapsed().as_secs_f64() })),
        "last_import": last,
        "thumbnails_pending": s.thumbnails.pending(),
        "thumbnails_generated": s.thumbnails.generated,
    })
}

fn assets_json(records: &[AssetRecord], cx: &mut App) -> Vec<Value> {
    let state = ProjectState::global(cx);
    let thumbnails: Vec<Option<PathBuf>> = state.update(cx, |state, _| records.iter().map(|record| state.thumbnail(&record.path)).collect());
    records
        .iter()
        .zip(thumbnails)
        .map(|(record, thumbnail)| {
            json!({
                "path": record.path,
                "kind": project::kind_key(record.kind),
                "size": record.size,
                "guid": record.guid,
                "thumbnail": thumbnail,
            })
        })
        .collect()
}

fn info_json(open: &OpenProject, record: &AssetRecord, thumbnail: Option<PathBuf>) -> Value {
    let uses: Vec<String> = record.dependencies.iter().filter_map(|guid| open.db.get(*guid).map(|dep| dep.path.clone())).collect();
    json!({
        "path": record.path,
        "kind": project::kind_key(record.kind),
        "size": record.size,
        "guid": record.guid,
        "hash": record.hash,
        "thumbnail": thumbnail,
        "outputs": open.outputs(record).into_iter().map(|(path, size)| json!({ "path": path, "size": size })).collect::<Vec<_>>(),
        "uses": uses,
        "used_by": open.used_by(record),
        "missing": record.missing,
        "settings": {
            "texture": record.texture,
            "gltf": record.gltf,
            "splat": record.splat,
        },
        "detected_role": open.roles.get(&record.guid).map(|role| role.key()),
        "lights_merged": open.last_import.as_ref().and_then(|last| last.lights_merged.iter().find(|(path, _)| *path == record.path)).map(|(_, merge)| json!({
            "before": merge.before, "after": merge.after, "cell": merge.cell,
        })),
    })
}

fn content_settings(params: &Value, cx: &mut App) -> Result<Step> {
    let path = str_param(params, "path")?.to_owned();
    let role = match params.get("role") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(key)) if key == "auto" => Some(None),
        Some(Value::String(key)) => Some(Some(
            TextureRole::from_key(key).with_context(|| format!("unknown role {key:?}: auto, color, color_alpha, normal, linear"))?,
        )),
        Some(_) => bail!("role must be a string"),
    };
    let max_size = optional_u32(params, "max_size")?;
    let virtual_texture = optional_bool(params, "virtual_texture")?;
    let merge = optional_bool(params, "merge_point_lights")?;
    let lights = optional_u32(params, "max_point_lights")?;
    let virtual_geometry = optional_bool(params, "virtual_geometry")?;
    let alpha_blend_as_mask = optional_bool(params, "alpha_blend_as_mask")?;
    let ignore_vertex_colors = optional_bool(params, "ignore_vertex_colors")?;
    // Subdivision of the Facet clusters for Displacement: the longest edge in metres, null = off.
    let facet_tessellation = match params.get("facet_tessellation") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => {
            let edge = value.as_f64().context("facet_tessellation: the longest edge in metres, or null")? as f32;
            if !(0.0..=100.0).contains(&edge) {
                bail!("facet_tessellation goes from 0 (off) to 100 metres");
            }
            Some((edge > 0.0).then_some(edge))
        }
    };
    // Triangle budget of the Facet fallback mesh (ray tracing, SDF, GI cards): null or 0 = automatic.
    let facet_fallback_triangles = match params.get("facet_fallback_triangles") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => {
            let count = value
                .as_u64()
                .context("facet_fallback_triangles: triangle count (128..500000), 0 or null for automatic")?;
            if count == 0 {
                Some(None)
            } else if !(128..=500_000).contains(&count) {
                bail!("facet_fallback_triangles goes from 128 to 500000 (or 0 / null for automatic)");
            } else {
                Some(Some(count as u32))
            }
        }
    };
    let state = ProjectState::global(cx);
    let kind = {
        let s = state.read(cx);
        open_project(s.current.as_ref())?.record(&path).with_context(|| format!("no asset {path:?} in Content"))?.kind
    };
    let model = if kind == AssetKind::Gltf {
        crate::model_options::ModelChange::from_json(params)?
    } else {
        crate::model_options::refuse(params)?;
        Default::default()
    };
    let axes = match params.get("axes").filter(|_| kind != AssetKind::Gltf) {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(key)) => Some(Some(SplatAxes::from_key(key).with_context(|| format!("unknown axes {key:?}: y_up, y_down"))?)),
        Some(_) => bail!("axes must be \"y_up\", \"y_down\" or null"),
    };
    let pivot = match params.get("pivot") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::String(key)) => Some(Some(oxide_project::Pivot::from_key(key).with_context(|| format!("unknown pivot {key:?}: file, center, bottom_center"))?)),
        Some(_) => bail!("pivot must be \"file\", \"center\", \"bottom_center\" or null"),
    };
    let pivot_offset = match params.get("pivot_offset") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => {
            let offset: [f32; 3] = serde_json::from_value(value.clone()).context("pivot_offset: [x, y, z] in metres, or null")?;
            Some((offset != [0.0; 3]).then_some(offset))
        }
    };
    let sh_degree = optional_u32(params, "max_sh_degree")?;
    if let Some(Some(degree)) = sh_degree
        && degree > 3
    {
        bail!("max_sh_degree goes from 0 to 3");
    }
    let texture_change = role.is_some() || max_size.is_some() || virtual_texture.is_some();
    let gltf_change = merge.is_some()
        || lights.is_some()
        || pivot.is_some()
        || pivot_offset.is_some()
        || virtual_geometry.is_some()
        || alpha_blend_as_mask.is_some()
        || ignore_vertex_colors.is_some()
        || facet_tessellation.is_some()
        || facet_fallback_triangles.is_some()
        || !model.is_empty();
    if texture_change && kind != oxide_project::AssetKind::Texture {
        bail!("role, max_size and virtual_texture apply to textures only");
    }
    if gltf_change && kind != oxide_project::AssetKind::Gltf {
        bail!(
            "merge_point_lights, max_point_lights, pivot, pivot_offset, virtual_geometry, alpha_blend_as_mask, ignore_vertex_colors, facet_tessellation and facet_fallback_triangles apply to models (glTF, GLB) only"
        );
    }
    let splat_change = axes.is_some() || sh_degree.is_some();
    if splat_change && kind != oxide_project::AssetKind::Splat {
        bail!("max_sh_degree applies to Gaussian splats only, axes to splats and models");
    }
    state.update(cx, |state, cx| {
        state.update_settings(
            &path,
            move |meta| {
                if texture_change {
                    let texture = meta.texture.get_or_insert_with(TextureSettings::default);
                    if let Some(role) = role {
                        texture.role = role;
                    }
                    if let Some(max_size) = max_size {
                        texture.max_size = max_size;
                    }
                    if let Some(virtual_texture) = virtual_texture {
                        texture.virtual_texture = virtual_texture;
                    }
                }
                if gltf_change {
                    let gltf = meta.gltf.get_or_insert_with(GltfSettings::default);
                    model.apply(gltf);
                    if let Some(merge) = merge {
                        gltf.merge_point_lights = merge;
                    }
                    if let Some(lights) = lights {
                        gltf.max_point_lights = lights;
                    }
                    if let Some(pivot) = pivot {
                        gltf.pivot = pivot;
                    }
                    if let Some(offset) = pivot_offset {
                        gltf.pivot_offset = offset;
                    }
                    if let Some(value) = virtual_geometry {
                        gltf.virtual_geometry = value.filter(|on| *on);
                    }
                    if let Some(value) = alpha_blend_as_mask {
                        gltf.alpha_blend_as_mask = value.filter(|on| *on);
                    }
                    if let Some(value) = ignore_vertex_colors {
                        gltf.ignore_vertex_colors = value.filter(|on| *on);
                    }
                    if let Some(value) = facet_tessellation {
                        gltf.facet_tessellation = value;
                    }
                    if let Some(value) = facet_fallback_triangles {
                        gltf.facet_fallback_triangles = value;
                    }
                }
                if splat_change {
                    let splat = meta.splat.get_or_insert_with(SplatSettings::default);
                    if let Some(axes) = axes {
                        splat.axes = axes;
                    }
                    if let Some(degree) = sh_degree {
                        splat.max_sh_degree = degree;
                    }
                }
            },
            cx,
        )
    })?;
    let registry = oxide_project::AssetRegistry::load(&open_project(state.read(cx).current.as_ref())?.content_dir())?;
    let meta = registry.get(&path).cloned().with_context(|| format!("{path} is not in the asset registry"))?;
    Ok(Step::Done(json!({ "path": path, "texture": meta.texture, "gltf": meta.gltf, "splat": meta.splat, "reimporting": true })))
}

fn content_spawn(params: &Value, cx: &mut App) -> Result<Step> {
    let path = str_param(params, "path")?.to_owned();
    {
        let state = ProjectState::global(cx);
        let s = state.read(cx);
        let known = open_project(s.current.as_ref())?.record(&path).is_some() || Session::global(cx).read(cx).actors.iter().any(|entry| entry.actor == path);
        anyhow::ensure!(known, "no asset {path:?} in Content, and no actor with this name");
    }
    if Session::global(cx).read(cx).playing {
        bail!("stop Play In Editor before placing assets");
    }
    let viewport = match (params.get("x").and_then(Value::as_f64), params.get("y").and_then(Value::as_f64)) {
        (Some(x), Some(y)) => Some([x as f32, y as f32]),
        _ => None,
    };
    let position = match params.get("position") {
        Some(Value::Array(items)) if items.len() == 3 => {
            let mut position = [0.0f32; 3];
            for (slot, item) in position.iter_mut().zip(items) {
                *slot = item.as_f64().context("position must be three numbers")? as f32;
            }
            Some(position)
        }
        Some(_) => bail!("position must be [x, y, z]"),
        None => None,
    };
    let client = client(cx)?;
    let request = SpawnAsset { path: path.clone(), viewport, position, ground: None, name: None, parent: None };
    Ok(Step::Offload {
        work: Box::new(move || {
            let entity = client.spawn_asset(&request)?;
            let group = client.serialize_entities(&[entity])?;
            Ok(json!({ "entity": entity, "path": request.path, "group": group }))
        }),
        after: Some(Box::new(move |value: &Value, cx: &mut App| {
            let Some(entity) = value["entity"].as_u64() else { return };
            let Ok(group) = serde_json::from_value::<SerializedEntities>(value["group"].clone()) else { return };
            Session::global(cx).update(cx, |session, cx| {
                session.undo.record(Command::Spawned {
                    label: format!("Place {}", project::file_name(&path)),
                    group,
                    created: vec![entity],
                });
                session.refresh_entities(cx);
                session.set_selection(vec![entity], cx);
            });
        })),
    })
}

/// The capture: an editor window, the Project Browser, the Import dialog, the Editor Preferences,
/// the Project README, the changelog or the splash.
fn screenshot(params: &Value, cx: &mut App) -> Result<Step> {
    let browser_requested = params.get("window").and_then(Value::as_str) == Some("project_browser");
    let hwnd = if params.get("window").and_then(Value::as_str) == Some("import_dialog") {
        crate::import_dialog::hwnd(cx).context("no Import dialog is open")?
    } else if params.get("window").and_then(Value::as_str) == Some("new_scene") {
        crate::new_scene::hwnd(cx).context("the New Scene window is not open: command.run file.new_scene")?
    } else if params.get("window").and_then(Value::as_str) == Some("splash") {
        crate::splash::hwnd(cx).context("the splash screen is not showing (it shows while a project opens)")?
    } else if params.get("window").and_then(Value::as_str) == Some("preferences") {
        crate::preferences::hwnd(cx).context("the Editor Preferences are not open: preferences.open")?
    } else if params.get("window").and_then(Value::as_str) == Some("project_settings") {
        crate::project_settings::hwnd(cx).context("the Project Settings are not open: project.settings.open")?
    } else if params.get("window").and_then(Value::as_str) == Some("readme") {
        crate::readme::hwnd(cx).context("the Project README is not open: project.readme.open")?
    } else if params.get("window").and_then(Value::as_str) == Some("changelog") {
        crate::changelog::hwnd(cx).context("the changelog is not open: changelog.open")?
    } else if let Some(own @ ("addons" | "addon_dialog")) = params.get("window").and_then(Value::as_str) {
        let handle = crate::addons::window::handle(own, cx).context("the window is not open: addon.open")?;
        handle.update(cx, |_, window, _| win32::hwnd_of(window)).ok().flatten().context("the window is closed")?
    } else if browser_requested || Workspace::try_global(cx).is_none() {
        let handle = project_browser::window(cx).context("neither the editor nor the Project Browser is open")?;
        handle
            .update(cx, |_, window, _| win32::hwnd_of(window))
            .ok()
            .flatten()
            .context("the Project Browser window is closed")?
    } else {
        // While a project opens the editor is still hidden: what one sees is the splash.
        let hwnd = crate::control::target_hwnd(params.get("window"), cx)?;
        if win32::is_visible(hwnd) { hwnd } else { crate::splash::hwnd(cx).context("the window is not on screen yet")? }
    };
    let path = match params.get("path").and_then(Value::as_str) {
        Some(path) => PathBuf::from(path),
        None => crate::control::default_screenshot_path(),
    };
    Ok(Step::Offload {
        work: Box::new(move || {
            let (width, height) = win32::capture_png(hwnd, &path)?;
            Ok(json!({ "path": path, "width": width, "height": height }))
        }),
        after: None,
    })
}

/// `scene.new`: what *File › New Scene* does, without its window.
fn new_scene(params: &Value, cx: &mut App) -> Result<Step> {
    use crate::new_scene::{self, EMPTY, EMPTY_LARGE_WORLD};
    let preset = params.get("preset").and_then(Value::as_str).unwrap_or(EMPTY).to_owned();
    let known: Vec<String> = new_scene::presets()?.into_iter().map(|preset| preset.id).collect();
    anyhow::ensure!(known.contains(&preset), "there is no preset `{preset}` (presets: {})", known.join(", "));
    if params.get("force").and_then(Value::as_bool) != Some(true) {
        anyhow::ensure!(!crate::session::Session::global(cx).read(cx).has_unsaved_changes(), "the open level has unsaved changes: save them or pass force=true");
    }
    if preset != EMPTY && preset != EMPTY_LARGE_WORLD {
        let copy = new_scene::copy(&preset, cx)?;
        return Ok(Step::Finish {
            work: Box::new(move || Ok(json!(copy()?))),
            finish: Box::new(|path, cx| {
                let path: String = serde_json::from_value(path)?;
                new_scene::added_to_project(path.clone(), false, cx);
                Ok(json!({ "path": path }))
            }),
        });
    }
    let client = crate::control::client(cx)?;
    Ok(Step::Offload {
        work: Box::new(move || Ok(serde_json::to_value(client.new_scene(preset == EMPTY_LARGE_WORLD)?)?)),
        after: Some(Box::new(|_, cx| crate::session::Session::global(cx).update(cx, |session, cx| session.scene_was_renewed(cx)))),
    })
}

/// Changing project from the API cannot ask anything: with unsaved changes
/// (level or assets open) `force` is needed, otherwise they would be lost silently.
fn check_unsaved(params: &Value, cx: &App) -> Result<()> {
    if params.get("force").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let level = crate::session::Session::global(cx).read(cx).has_unsaved_changes();
    let documents = crate::workspace::Workspace::try_global(cx).is_some_and(|workspace| !workspace.read(cx).dirty_documents().is_empty());
    if level || documents {
        bail!("the open project has unsaved changes: save them or pass force=true");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_parameters() {
        let params = json!({ "a": null, "b": 512, "c": true });
        assert_eq!(optional_u32(&params, "a").unwrap(), Some(None));
        assert_eq!(optional_u32(&params, "b").unwrap(), Some(Some(512)));
        assert_eq!(optional_u32(&params, "z").unwrap(), None);
        assert_eq!(optional_bool(&params, "c").unwrap(), Some(Some(true)));
        assert!(optional_u32(&params, "c").is_err());
    }
}
