//! The control API of the Live module (`live.*`, `music.*`, `level.current`):
//! everything goes to the game (`oxide_protocol::live`). `level.open` is in
//! `control.rs`, because outside Play it opens the level in the editor.

use anyhow::{Context as _, Result};
use gpui::App;
use oxide_protocol::editor_control::methods;
use oxide_protocol::live::methods as game;
use serde_json::{Value, json};

use crate::control::{Step, client};
use crate::session::Session;

/// `Some` if the method belongs to this module.
pub fn dispatch(method: &str, params: &Value, cx: &mut App) -> Option<Result<Step>> {
    let params = params.clone();
    let result = match method {
        methods::LIVE_STATE => forward(game::STATE, None, cx),
        methods::LIVE_ANALYSIS => forward(game::ANALYSIS, None, cx),
        methods::LIVE_CLOCK => forward(game::CLOCK, Some(params), cx),
        methods::LIVE_CLOCK_TAP => forward(game::CLOCK_TAP, None, cx),
        methods::LIVE_CONTROLLERS => forward(game::CONTROLLERS, None, cx),
        methods::LIVE_MIDI_CONNECT => forward(game::MIDI_CONNECT, Some(params), cx),
        methods::LIVE_OSC_LISTEN => (|| {
            params.get("port").and_then(Value::as_u64).filter(|port| *port <= 65535).context("`port`: a UDP port (0 closes it)")?;
            forward(game::OSC_LISTEN, Some(params), cx)
        })(),
        methods::LIVE_LEARN => forward(game::LEARN, Some(params), cx),
        methods::LIVE_MAPPING => (|| {
            params.get("name").and_then(Value::as_str).context("`name`: the control")?;
            forward(game::MAPPING, Some(params), cx)
        })(),
        methods::LIVE_PATCHES => forward(game::PATCHES, None, cx),
        methods::LIVE_PATCH_SET => (|| {
            params.get("patch").and_then(Value::as_str).context("`patch`: the name of the patch")?;
            params.get("enabled").and_then(Value::as_bool).context("`enabled`: true or false")?;
            forward(game::PATCH_SET, Some(params), cx)
        })(),
        methods::LIVE_ENTITY => (|| {
            let entity = match params.get("entity").and_then(Value::as_u64) {
                Some(entity) => entity,
                None => Session::global(cx).read(cx).selected.context("no `entity` given and nothing selected")?,
            };
            forward(game::ENTITY, Some(json!({ "entity": entity })), cx)
        })(),
        methods::MUSIC_STATE => forward(game::MUSIC, None, cx),
        methods::MUSIC_PLAY => (|| {
            params.get("path").and_then(Value::as_str).context("`path`: the Content path of the track")?;
            forward(game::MUSIC_PLAY, Some(params), cx)
        })(),
        methods::MUSIC_CROSSFADE => (|| {
            let path = params.get("path").and_then(Value::as_str).context("`path`: the Content path of the track")?;
            let seconds = params.get("seconds").and_then(Value::as_f64).unwrap_or(2.0);
            let mut request = json!({ "path": path, "fade": seconds, "looping": true });
            if let Some(bpm) = params.get("bpm") {
                request["bpm"] = bpm.clone();
            }
            forward(game::MUSIC_PLAY, Some(request), cx)
        })(),
        methods::MUSIC_QUEUE => (|| {
            let path = params.get("path").and_then(Value::as_str).context("`path`: the Content path of the track")?;
            let at = params.get("at").and_then(Value::as_str).unwrap_or("next_bar");
            let mut request = json!({ "path": path, "at": at, "looping": true });
            if let Some(bpm) = params.get("bpm") {
                request["bpm"] = bpm.clone();
            }
            forward(game::MUSIC_PLAY, Some(request), cx)
        })(),
        methods::MUSIC_STOP => forward(game::MUSIC_STOP, Some(params), cx),
        methods::LEVEL_CURRENT => forward(game::LEVEL, None, cx),
        _ => return None,
    };
    Some(result)
}

fn forward(method: &'static str, params: Option<Value>, cx: &App) -> Result<Step> {
    let client = client(cx)?;
    let params = params.filter(|p| !p.is_null());
    Ok(Step::Offload { work: Box::new(move || client.call(method, params)), after: None })
}
