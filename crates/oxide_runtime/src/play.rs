//! Play-In-Editor, come in Unreal: Play salva la scena e fa partire la
//! simulazione dalle camere del gioco; Stop la ferma e rimette la scena
//! esattamente com'era prima del Play (entità create o distrutte giocando
//! comprese). Pausa resta `oxide.simulation.set`.
//!
//! Lo snapshot è la scena intera come in [`crate::scene`], tenuto in memoria
//! senza passare dal testo (così tiene anche gli handle di mesh e materiali):
//! non si scrive niente su disco. Gli id delle entità cambiano allo
//! Stop; l'editor lo sa da `play_revision` e svuota selezione e annulla.

use crate::scene;
use bevy::prelude::*;
use bevy::remote::BrpResult;
use oxide_protocol::editing::methods;
use oxide_remote::editor::EditorState;
use oxide_remote::{OxideRemotePlugin, internal_error};
use serde_json::Value;

/// La scena com'era al Play (in memoria, con gli handle di mesh e materiali).
#[derive(Resource)]
struct PlaySnapshot(bevy::world_serialization::DynamicWorld);

pub(crate) fn register(plugin: OxideRemotePlugin) -> OxideRemotePlugin {
    plugin
        .with_method(methods::PLAY_START, start_method)
        .with_method(methods::PLAY_STOP, stop_method)
}

pub fn start(world: &mut World) -> Result<(), String> {
    if world.get_resource::<EditorState>().is_none() {
        return Err("Play-In-Editor needs the editor".to_owned());
    }
    if world.contains_resource::<PlaySnapshot>() {
        return Err("already playing".to_owned());
    }
    let snapshot = scene::snapshot(world);
    world.insert_resource(PlaySnapshot(snapshot));
    let mut state = world.resource_mut::<EditorState>();
    state.playing = true;
    state.play_revision += 1;
    state.select(Vec::new());
    world.resource_mut::<Time<Virtual>>().unpause();
    info!("play in editor: started");
    Ok(())
}

pub fn stop(world: &mut World) -> Result<(), String> {
    let Some(PlaySnapshot(snapshot)) = world.remove_resource::<PlaySnapshot>() else {
        return Err("not playing".to_owned());
    };
    world.resource_mut::<Time<Virtual>>().pause();
    let entities = scene::restore_snapshot(world, &snapshot)?;
    if let Some(mut state) = world.get_resource_mut::<EditorState>() {
        state.playing = false;
        state.play_revision += 1;
        state.select(Vec::new());
    }
    info!("play in editor: stopped, scene restored ({entities} entities)");
    Ok(())
}

fn start_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    start(world).map_err(internal_error)?;
    Ok(Value::Null)
}

fn stop_method(In(_): In<Option<Value>>, world: &mut World) -> BrpResult {
    stop(world).map_err(internal_error)?;
    Ok(Value::Null)
}
