//! Oxide: pipelines in a browser, made without stopping it.
//!
//! `createRenderPipeline` compiles the shader in the graphics process of the browser, one
//! pipeline after the other, and until it is done no page is drawn: some seconds for a PBR
//! material. `createRenderPipelineAsync` does it on other threads, several at once, but wgpu
//! has no way to ask for it. So a pipeline is created twice: the first time the browser gets
//! the descriptor of wgpu in the other function, and wgpu an object that nobody draws with; the
//! second time, when the pipeline is there, wgpu gets it.

use bevy_shader::ShaderCacheError;
use alloc::string::{String, ToString};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
let aside = false; // the next pipeline is to be made aside
let promise;       // of that pipeline
let made;          // what the next call gives back

for (const name of ["createRenderPipeline", "createComputePipeline"]) {
  const device = globalThis.GPUDevice?.prototype;
  const create = device?.[name];
  if (!create) continue;
  device[name] = function (descriptor) {
    if (made) {
      const pipeline = made;
      made = undefined;
      return pipeline;
    }
    if (!aside) return create.call(this, descriptor);
    aside = false;
    promise = this[`${name}Async`](descriptor);
    return {};
  };
}

export function pipeline_aside() {
  promise = undefined;
  aside = true;
}

export function pipeline_promise() {
  aside = false;
  return promise;
}

export function pipeline_made(pipeline) {
  made = pipeline;
}
"#)]
extern "C" {
    fn pipeline_aside();
    fn pipeline_promise() -> Option<js_sys::Promise>;
    fn pipeline_made(pipeline: &JsValue);
}

/// What `create` creates, a pipeline, when the browser has compiled it. `create` is called
/// twice, and both times it must ask the device for the same one.
pub(super) async fn make<T>(create: impl Fn() -> T) -> Result<T, ShaderCacheError> {
    pipeline_aside();
    let created = create();
    let Some(promise) = pipeline_promise() else {
        // Not asked to WebGPU: it is the real one.
        return Ok(created);
    };
    match wasm_bindgen_futures::JsFuture::from(promise).await {
        Ok(pipeline) => {
            pipeline_made(&pipeline);
            Ok(create())
        }
        Err(error) => Err(ShaderCacheError::CreateShaderModule(message(&error))),
    }
}

fn message(error: &JsValue) -> String {
    js_sys::Reflect::get(error, &"message".into())
        .ok()
        .and_then(|message| message.as_string())
        .unwrap_or_else(|| "the browser does not say why".to_string())
}
