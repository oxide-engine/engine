//! Actors in the editor (`docs/actors.md`): the list of those that can be placed, making one
//! from objects of the level, unpacking and resetting an instance.

use crate::asset_actions::{self, NewAsset};
use crate::i18n::{tr, trf};
use crate::project::ProjectState;
use crate::session::Session;
use crate::undo::Command;
use anyhow::{Context as _, Result};
use std::path::{Path, PathBuf};
use gpui::{App, Context, SharedString};
use oxide_protocol::actors::{ActorEntry, ActorList, ActorTree, AppliedActor, CreateActor, CreatedActor, EXTENSION, Replaced, ResetActor, methods};
use oxide_protocol::editing::EntityId;

/// The icon (SVG name) of the actor called `actor`: a content path or a name of the code.
pub fn icon(actor: &str, cx: &App) -> &'static str {
    Session::global(cx).read(cx).actors.iter().find(|entry| entry.actor == actor).map_or("actor", |entry| crate::icons::actor_icon(&entry.icon))
}

/// `doors/wooden.oxactor` → `wooden`, `Enemies/Turret` → `Turret`.
pub fn label(actor: &str) -> &str {
    let file = actor.rsplit('/').next().unwrap_or(actor);
    file.strip_suffix(EXTENSION).and_then(|stem| stem.strip_suffix('.')).unwrap_or(file)
}

/// The text of a new actor file: one object with nothing in it, or a variant of `base`.
pub fn new_text(name: &str, base: Option<&str>) -> String {
    let name = ron_string(name);
    let actor = base.map(|base| format!("        \"oxide_runtime::actors::Actor\": (\n          actor: {},\n          changes: [],\n        ),\n", ron_string(base)));
    format!(
        "(\n  resources: {{}},\n  entities: {{\n    1: (\n      components: {{\n        \"bevy_camera::visibility::Visibility\": Inherited,\n        \"bevy_ecs::name::Name\": {name},\n        \"bevy_transform::components::transform::Transform\": (\n          translation: (0.0, 0.0, 0.0),\n          rotation: (0.0, 0.0, 0.0, 1.0),\n          scale: (1.0, 1.0, 1.0),\n        ),\n{}      }},\n    ),\n  }},\n)\n",
        actor.unwrap_or_default()
    )
}

fn ron_string(text: &str) -> String {
    format!("{text:?}")
}

/// A new file next to `base` that follows it, except for what is changed in it.
pub fn create_variant(base: &str, cx: &mut App) -> Result<String> {
    // An actor of the code has no folder: the variant goes in the one in view.
    let folder = if oxide_protocol::actors::is_actor_file(base) {
        crate::project::parent_folder(base).unwrap_or_default().to_owned()
    } else {
        ProjectState::global(cx).read(cx).folder.clone()
    };
    let file = crate::material::unique_name(&asset_actions::open(cx)?.join(&folder), &format!("{}_Variant", label(base)), EXTENSION);
    asset_actions::create(NewAsset::Actor, &folder, asset_actions::split_extension(&file).0, Some(base), cx)
}

/// Writes the file the game made and makes the asset known.
pub fn write(path: &str, text: &str, cx: &mut App) -> Result<()> {
    let file = asset_actions::open(cx)?.join(path);
    std::fs::create_dir_all(file.parent().context("no folder")?)?;
    std::fs::write(file, text)?;
    ProjectState::global(cx).update(cx, |state, cx| state.import_all(trf("New {path}", &[("path", &path)]), cx));
    Ok(())
}

/// One undo step for entities that took the place of others.
fn replaced(label: String, replaced: Replaced) -> Command {
    let created = replaced.after.roots.iter().map(|root| root.entity).collect();
    Command::Batch {
        label: label.clone(),
        commands: vec![
            Command::Despawned { label: label.clone(), group: replaced.before, alive: Vec::new() },
            Command::Spawned { label, group: replaced.after, created },
        ],
    }
}

impl Session {
    /// Reads the actors that can be placed.
    pub fn refresh_actors(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client() else { return };
        cx.spawn(async move |this, cx| {
            let list = cx.background_executor().spawn(async move { client.call_as::<ActorList>(methods::LIST, serde_json::json!({})) }).await;
            this.update(cx, |this, cx| {
                // A game compiled with an older engine has none.
                let actors: Vec<ActorEntry> = list.map(|list| list.actors).unwrap_or_default();
                if this.actors != actors {
                    this.actors = actors;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The selected objects become the actor `path`, and an instance takes their place.
    pub fn create_actor(&mut self, entities: Vec<u64>, path: String, cx: &mut Context<Self>) {
        if self.playing {
            crate::toasts::Toast::error(tr("Stop Play first")).show(cx);
            return;
        }
        let request = CreateActor { entities, path: path.clone() };
        self.run_brp(
            "Create Actor",
            cx,
            move |client| client.call_as::<CreatedActor>(methods::CREATE, request),
            move |this, made, cx| this.actor_created(path, made, cx),
        );
    }

    /// Keeps the file of an actor the game just made, and the undo step.
    pub fn actor_created(&mut self, path: String, made: CreatedActor, cx: &mut Context<Self>) {
        if let Err(err) = write(&path, &made.text, cx) {
            crate::toasts::Toast::error(tr("Cannot write the file")).text(format!("{err:#}")).show(cx);
        }
        self.undo.record(replaced(trf("Create {name}", &[("name", &label(&path))]), made.replaced));
        self.refresh_actors(cx);
        self.refresh_entities(cx);
        self.set_selection(vec![made.entity], cx);
    }

    /// What the instance (or an object of it) changes becomes its actor's, and the other
    /// instances follow, in every level.
    pub fn apply_actor(&mut self, entity: u64, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(!self.playing, tr("Stop Play first"));
        let content = asset_actions::open(cx)?;
        // What is not saved yet in the window of an actor would be lost.
        let unsaved: Vec<String> = self.actors.iter().map(|entry| entry.actor.clone()).filter(|path| crate::panels::asset_document::is_dirty(path)).collect();
        self.run_brp(
            "Apply to Actor",
            cx,
            move |client| {
                let tree = client.call_as::<ActorTree>(methods::TREE, EntityId { entity })?;
                anyhow::ensure!(
                    !unsaved.contains(&tree.actor),
                    trf("{name} has changes in its window: save them first", &[("name", &label(&tree.actor))])
                );
                let done = client.call_as::<AppliedActor>(methods::APPLY, EntityId { entity })?;
                std::fs::write(content.join(&done.path), &done.text)?;
                Ok((done, content))
            },
            |this, (done, content), cx| {
                let name = label(&done.path).to_owned();
                let step = trf("Apply to {name}", &[("name", &name)]);
                let Command::Batch { mut commands, .. } = replaced(step.clone(), done.replaced) else { return };
                // Last, so that an undo gives the file its text back before the instance its changes.
                commands.push(Command::ActorFile { label: step.clone(), content, path: done.path, before: done.before, after: done.text });
                this.undo.record(Command::Batch { label: step, commands });
                let text = match done.left.len() {
                    0 => tr("Every copy has these values now."),
                    _ => tr("The values that name an object of the level stay in this copy."),
                };
                crate::toasts::Toast::info(trf("{name} changed", &[("name", &name)])).text(text.to_string()).show(cx);
                this.refresh_actors(cx);
                this.refresh_entities(cx);
                this.refresh_details(cx);
            },
        );
        Ok(())
    }

    /// The instance becomes ordinary objects of the level.
    pub fn unpack_actor(&mut self, entity: u64, cx: &mut Context<Self>) {
        self.run_brp(
            "Unpack",
            cx,
            move |client| client.call_as::<Replaced>(methods::UNPACK, EntityId { entity }),
            |this, done, cx| this.actor_replaced(tr("Unpack").to_string(), done, cx),
        );
    }

    /// Back to the values of the actor: of a component, of an object, or of the whole
    /// instance (its root, without a component).
    pub fn reset_actor(&mut self, entity: u64, component: Option<String>, cx: &mut Context<Self>) {
        self.run_brp(
            "Reset",
            cx,
            move |client| client.call_as::<Replaced>(methods::RESET, ResetActor { entity, component }),
            |this, done, cx| this.actor_replaced(tr("Reset to Default").to_string(), done, cx),
        );
    }

    pub fn actor_replaced(&mut self, label: String, done: Replaced, cx: &mut Context<Self>) {
        self.undo.record(replaced(label, done));
        self.refresh_entities(cx);
        self.refresh_details(cx);
    }
}

/// Asks for name and folder, then makes an actor of the selected objects.
pub fn ask_create(cx: &mut App) {
    let selection = Session::global(cx).read(cx).selection.clone();
    if selection.is_empty() {
        crate::toasts::Toast::info(tr("Select the objects to make an actor of")).show(cx);
        return;
    }
    let name = {
        let session = Session::global(cx).read(cx);
        session.entities.iter().find(|row| Some(&row.id) == selection.last()).and_then(|row| row.name.clone()).filter(|_| selection.len() == 1)
    };
    crate::create_asset::open_for_objects(selection, name, cx);
}

/// The instances among the selected objects.
pub fn selected_instances(cx: &App) -> Vec<(u64, String)> {
    let session = Session::global(cx).read(cx);
    let actor = |id: &u64| session.entities.iter().find(|row| row.id == *id).and_then(|row| Some((*id, row.actor.clone()?)));
    session.selection.iter().filter_map(actor).collect()
}

/// The source of an actor declared in the game's code: relative to the game folder as the
/// Reference Viewer names it, and the line.
pub fn source_of(entry: &ActorEntry, game: &Path) -> Option<(String, u32)> {
    let source = entry.source.as_ref().filter(|_| !entry.engine)?;
    // As the compiler was given it: from the folder of the workspace the game is in.
    let file = game.ancestors().map(|dir| dir.join(&source.file)).find(|file| file.is_file())?;
    let file = file.strip_prefix(game).unwrap_or(&file).to_string_lossy().replace('\\', "/");
    Some((file, source.line))
}

/// Where `actor` is declared, if it is in the game's code.
pub fn declared(actor: &str, cx: &App) -> Option<(PathBuf, SharedString)> {
    let game = crate::project::ProjectState::global(cx).read(cx).current.as_ref()?.game_dir.clone().ok()?;
    let session = Session::global(cx).read(cx);
    let (file, line) = source_of(session.actors.iter().find(|entry| entry.actor == actor)?, &game)?;
    let place = trf("{file}, line {line}", &[("file", &file), ("line", &line)]);
    Some((game.join(file), place.into()))
}

/// Opens an actor where it is made: its window, or its source in the program for the `.rs` files.
pub fn edit(actor: &str, cx: &mut App) {
    if oxide_protocol::actors::is_actor_file(actor) {
        return asset_actions::open_asset(actor, cx);
    }
    match declared(actor, cx) {
        Some((file, place)) => {
            crate::toasts::Toast::info(place).show(cx);
            cx.open_with_system(&file);
        }
        None => {
            crate::toasts::Toast::info(tr("This actor comes with the engine: make a variant to change it")).show(cx);
        }
    }
}

/// What an actor is, for a tooltip.
pub fn describe(actor: &str, cx: &App) -> SharedString {
    let session = Session::global(cx).read(cx);
    let Some(entry) = session.actors.iter().find(|entry| entry.actor == actor) else {
        return trf("{actor}: this actor is not in the project any more", &[("actor", &actor)]).into();
    };
    if let Some(error) = &entry.error {
        return error.clone().into();
    }
    match (entry.description.is_empty(), &entry.base) {
        (false, _) => format!("{actor}\n{}", crate::i18n::tr_dyn(&entry.description)).into(),
        (true, Some(base)) => trf("{actor}, a variant of {base}", &[("actor", &actor), ("base", base)]).into(),
        _ => actor.to_owned().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(label("doors/wooden.oxactor"), "wooden");
        assert_eq!(label("Enemies/Turret"), "Turret");
    }

    #[test]
    fn a_new_actor_is_ron() {
        let text = new_text("The \"door\"", Some("doors/a.oxactor"));
        ron::from_str::<ron::Value>(&text).unwrap();
        assert!(text.contains("doors/a.oxactor"));
    }
}
