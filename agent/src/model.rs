use crate::{Error, Message, Result, ToolCall, ToolSpec};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    future::Future,
    pin::Pin,
    rc::Rc,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;
#[derive(Clone, Debug)]
pub struct ModelRequest {
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub output_limit: usize,
}
#[derive(Clone, Debug)]
pub enum ModelEvent {
    Text(String),
    Call(ToolCall),
    Usage { input: u64, output: u64 },
    Finished,
}
pub trait Model {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>>;
    /// Conservative byte bound for unknown tokenizers; adapters may override.
    fn tokens(&self, text: &str) -> usize {
        text.len()
    }
}
#[derive(Default)]
pub struct DemoModel;
impl Model for DemoModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        Box::pin(async move {
            let last = request
                .messages
                .last()
                .cloned()
                .unwrap_or_else(|| Message::text("user", ""));
            if last.role == "user" && request.tools.iter().any(|t| t.name == "fs.list") {
                events
                    .send(ModelEvent::Call(ToolCall {
                        id: "demo-list".into(),
                        name: "fs.list".into(),
                        arguments: json!({"path":"."}),
                    }))
                    .await
                    .map_err(|_| Error::Cancelled)?;
            } else {
                let text = if last.role == "tool" {
                    format!(
                        "Demo completed. Observed tool result: {}\nConfigure an HTTP model for real reasoning.",
                        last.content
                    )
                } else {
                    format!("Demo response: {}", last.content)
                };
                for part in text.split_inclusive(' ') {
                    tokio::select! {_ = cancel.cancelled()=>return Err(Error::Cancelled),_ = tokio::time::sleep(std::time::Duration::from_millis(12))=>{}}
                    events
                        .send(ModelEvent::Text(part.into()))
                        .await
                        .map_err(|_| Error::Cancelled)?;
                }
            }
            events
                .send(ModelEvent::Finished)
                .await
                .map_err(|_| Error::Cancelled)?;
            Ok(())
        })
    }
}
/// Deterministic adapter for local behavior tests; never makes network calls.
pub struct ScriptedModel(pub RefCell<VecDeque<Result<Vec<ModelEvent>>>>);
impl Model for ScriptedModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let next = self
            .0
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]));
        Box::pin(async move {
            for event in next? {
                tokio::select! {_ = cancel.cancelled()=>return Err(Error::Cancelled),result=events.send(event)=>{result.map_err(|_|Error::Cancelled)?;}}
            }
            Ok(())
        })
    }
}
#[derive(Clone)]
pub struct HttpModel {
    client: reqwest::Client,
    endpoint: String,
    model: String,
    key: Option<String>,
}
impl HttpModel {
    pub fn new(config: &crate::ModelConfig) -> Result<Self> {
        let url = reqwest::Url::parse(&config.endpoint)
            .map_err(|e| Error::Configuration(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https")
            || url.query().is_some()
            || url.fragment().is_some()
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::Configuration("invalid model URL".into()));
        }
        let key = config
            .api_key_env
            .as_ref()
            .map(|name| {
                std::env::var(name).map_err(|_| {
                    Error::Configuration(format!("missing environment variable {name}"))
                })
            })
            .transpose()?;
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(180))
            .build()
            .map_err(|e| Error::Model(e.to_string()))?;
        Ok(Self {
            client,
            endpoint: config.endpoint.clone(),
            model: config.model.clone(),
            key,
        })
    }
}
impl Model for HttpModel {
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let this = self.clone();
        Box::pin(async move {
            tokio::select! {
                _ = cancel.cancelled()=>Err(Error::Cancelled),
                result=this.stream(request,events)=>result,
            }
        })
    }
}
impl HttpModel {
    async fn stream(&self, request: ModelRequest, events: mpsc::Sender<ModelEvent>) -> Result<()> {
        let messages=request.messages.iter().map(|m|{
            let mut value=json!({"role":m.role,"content":m.content});
            if !m.calls.is_empty(){value["tool_calls"]=json!(m.calls.iter().map(|c|json!({"id":c.id,"type":"function","function":{"name":wire_name(&c.name),"arguments":c.arguments.to_string()}})).collect::<Vec<_>>());}
            if let Some(id)=&m.call_id{value["tool_call_id"]=json!(id);}value
        }).collect::<Vec<_>>();
        let mut body = json!({"model":self.model,"messages":messages,"stream":true,"max_tokens":request.output_limit});
        if !request.tools.is_empty() {
            body["tools"]=json!(request.tools.iter().map(|t|json!({"type":"function","function":{"name":wire_name(&t.name),"description":t.description,"parameters":t.input}})).collect::<Vec<_>>());
        }
        let mut http = self.client.post(&self.endpoint).json(&body);
        if let Some(key) = &self.key {
            http = http.bearer_auth(key);
        }
        let response = http.send().await.map_err(|e| Error::Model(e.to_string()))?;
        if !response.status().is_success() {
            return Err(Error::Model(format!("HTTP {}", response.status())));
        }
        let mut stream = response.bytes_stream();
        let mut buffer = Vec::new();
        let mut parser = SseParser {
            names: request
                .tools
                .iter()
                .map(|t| (wire_name(&t.name), t.name.clone()))
                .collect(),
            ..Default::default()
        };
        while let Some(chunk) = stream.next().await {
            buffer.extend_from_slice(&chunk.map_err(|e| Error::Model(e.to_string()))?);
            if buffer.len() > 1_048_576 {
                return Err(Error::Protocol("SSE frame exceeds 1MiB".into()));
            }
            while let Some((index, len)) = boundary(&buffer) {
                let frame = String::from_utf8(buffer.drain(..index + len).collect())
                    .map_err(|e| Error::Protocol(e.to_string()))?;
                let data = frame
                    .lines()
                    .filter_map(|s| s.strip_prefix("data:").map(str::trim_start))
                    .collect::<Vec<_>>()
                    .join("\n");
                if data == "[DONE]" {
                    parser.finish(&events).await?;
                    return Ok(());
                }
                if !data.is_empty() {
                    parser.frame(&data, &events).await?;
                }
            }
        }
        Err(Error::Protocol("model stream ended without [DONE]".into()))
    }
}
fn boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    buffer
        .windows(2)
        .position(|v| v == b"\n\n")
        .map(|i| (i, 2))
        .or_else(|| {
            buffer
                .windows(4)
                .position(|v| v == b"\r\n\r\n")
                .map(|i| (i, 4))
        })
}
#[derive(Default)]
struct SseParser {
    names: BTreeMap<String, String>,
    calls: BTreeMap<u64, (String, String, String)>,
    finished: bool,
}
impl SseParser {
    async fn frame(&mut self, data: &str, events: &mpsc::Sender<ModelEvent>) -> Result<()> {
        let value: Value =
            serde_json::from_str(data).map_err(|e| Error::Protocol(e.to_string()))?;
        if let Some(error) = value.get("error") {
            return Err(Error::Model(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("provider error")
                    .into(),
            ));
        }
        if let Some(usage) = value.get("usage") {
            let _ = events
                .send(ModelEvent::Usage {
                    input: usage["prompt_tokens"].as_u64().unwrap_or(0),
                    output: usage["completion_tokens"].as_u64().unwrap_or(0),
                })
                .await;
        }
        let delta = &value["choices"][0]["delta"];
        if let Some(text) = delta["content"].as_str() {
            events
                .send(ModelEvent::Text(text.into()))
                .await
                .map_err(|_| Error::Cancelled)?;
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for call in calls {
                let index = call["index"]
                    .as_u64()
                    .ok_or_else(|| Error::Protocol("missing tool index".into()))?;
                let entry = self.calls.entry(index).or_default();
                if let Some(id) = call["id"].as_str() {
                    entry.0.push_str(id);
                }
                if let Some(name) = call["function"]["name"].as_str() {
                    entry.1.push_str(name);
                }
                if let Some(args) = call["function"]["arguments"].as_str() {
                    entry.2.push_str(args);
                }
                if entry.2.len() > 1_048_576 {
                    return Err(Error::Protocol("tool arguments exceed 1MiB".into()));
                }
            }
        }
        Ok(())
    }
    async fn finish(&mut self, events: &mpsc::Sender<ModelEvent>) -> Result<()> {
        if self.finished {
            return Err(Error::Protocol("duplicate stream finish".into()));
        }
        self.finished = true;
        for (_, (id, wire, args)) in std::mem::take(&mut self.calls) {
            let name = self.names.get(&wire).cloned().unwrap_or(wire);
            if id.is_empty() || name.is_empty() {
                return Err(Error::Protocol("incomplete tool call".into()));
            }
            let arguments = serde_json::from_str(&args)
                .map_err(|e| Error::Protocol(format!("invalid tool JSON: {e}")))?;
            events
                .send(ModelEvent::Call(ToolCall {
                    id,
                    name,
                    arguments,
                }))
                .await
                .map_err(|_| Error::Cancelled)?;
        }
        events
            .send(ModelEvent::Finished)
            .await
            .map_err(|_| Error::Cancelled)?;
        Ok(())
    }
}
fn wire_name(name: &str) -> String {
    // Hex encoding is collision-free and conforms to provider function names.
    format!(
        "t_{}",
        name.bytes().map(|b| format!("{b:02x}")).collect::<String>()
    )
}
pub type Models = BTreeMap<String, Rc<dyn Model>>;
