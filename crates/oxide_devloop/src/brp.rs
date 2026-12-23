//! Minimal BRP client (JSON-RPC over local HTTP), blocking.

use anyhow::{Result, anyhow};
use serde_json::{Value, json};
use std::time::Duration;

pub struct BrpClient {
    agent: ureq::Agent,
    url: String,
}

impl BrpClient {
    pub fn new(port: u16, timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .build()
            .into();
        Self {
            agent,
            url: format!("http://127.0.0.1:{port}"),
        }
    }

    pub fn call(&self, method: &str, params: Option<Value>) -> Result<Value> {
        let mut request = json!({ "jsonrpc": "2.0", "id": 1, "method": method });
        if let Some(params) = params {
            request["params"] = params;
        }
        let mut response = self.agent.post(&self.url).send_json(&request)?;
        let reply: Value = response.body_mut().read_json()?;
        if let Some(error) = reply.get("error") {
            let message = error.get("message").and_then(Value::as_str).map_or_else(|| error.to_string(), str::to_owned);
            return Err(anyhow!("{method}: {message}"));
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }
}
