//! The requests of the editor and their replies.

use bevy::prelude::*;
use futures_channel::oneshot;
use oxide_protocol::material::{PreviewParams, PreviewReply};
use oxide_render::material_graph::preview_desk::PreviewDesk;
use std::cell::RefCell;
use wasm_bindgen::prelude::*;

type Answer = oneshot::Sender<Result<PreviewReply, String>>;

thread_local! {
    static ASKED: RefCell<Vec<(PreviewParams, Answer)>> = const { RefCell::new(Vec::new()) };
}

/// A request of `oxide.material.preview` as JSON; the reply comes at the next frame.
#[wasm_bindgen]
pub async fn ask(request: String) -> Result<String, JsValue> {
    let request: PreviewParams = serde_json::from_str(&request).map_err(|error| JsValue::from_str(&error.to_string()))?;
    let (sender, receiver) = oneshot::channel();
    ASKED.with_borrow_mut(|asked| asked.push((request, sender)));
    let reply = receiver.await.map_err(|_| JsValue::from_str("the preview has stopped"))?.map_err(|error| JsValue::from_str(&error))?;
    serde_json::to_string(&reply).map_err(|error| JsValue::from_str(&error.to_string()))
}

pub fn build(app: &mut App) {
    app.add_systems(Last, answer);
}

fn answer(mut desk: PreviewDesk) {
    for (request, sender) in ASKED.with_borrow_mut(std::mem::take) {
        let _ = sender.send(desk.answer(&request));
    }
}
