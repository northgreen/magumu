//! 单连接的磁盘快照、文档版本与诊断缓存权威。
use super::{Failure, Server, fail, transport::Transport};
use crate::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

pub(super) struct Document {
    pub version: i32,
    pub digest: String,
    end: Value,
}
pub(super) struct Session {
    pub transport: Transport,
    pub capabilities: Value,
    pub initialized: bool,
    documents: BTreeMap<String, Document>,
    diagnostics: BTreeMap<String, (i32, Value)>,
    pull: BTreeMap<String, PullReport>,
}
struct PullReport {
    result_id: String,
    items: Value,
}
impl Session {
    pub fn new(transport: Transport) -> Self {
        Self {
            transport,
            capabilities: Value::Null,
            initialized: false,
            documents: BTreeMap::new(),
            diagnostics: BTreeMap::new(),
            pull: BTreeMap::new(),
        }
    }
    /// Session已由调用方保存，握手取消仍能close并真实回收。
    pub async fn initialize(&mut self, server: &Server) -> Result<()> {
        let result = self
            .query(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "rootUri": uri(&server.workspace)?,
                    "capabilities": {
                        "general": {"positionEncodings":["utf-16"]},
                        "textDocument": {
                            "publishDiagnostics": {"versionSupport":true},
                            "diagnostic": {"dynamicRegistration":false}
                        }
                    },
                    "workspaceFolders": [{"uri":uri(&server.workspace)?,
                        "name":server.name}]
                }),
            )
            .await?;
        self.capabilities = result["capabilities"].clone();
        if self.capabilities["positionEncoding"]
            .as_str()
            .is_some_and(|encoding| encoding != "utf-16")
        {
            return Err(fail(Failure::Encoding));
        }
        self.transport.notify("initialized", json!({})).await?;
        self.initialized = true;
        Ok(())
    }
    pub async fn sync(
        &mut self,
        path: &Path,
        language: &str,
    ) -> Result<Document> {
        let text = disk(path).await?;
        let digest = digest(&text);
        let uri = uri(path)?;
        if let Some(previous) = self.documents.get(&uri)
            && previous.digest == digest
        {
            return Ok(Document {
                version: previous.version,
                digest,
                end: previous.end.clone(),
            });
        }
        if self.documents.len() >= 128 && !self.documents.contains_key(&uri) {
            return Err(fail(Failure::Limit));
        }
        let previous = self.documents.get(&uri);
        let version = match previous {
            Some(document) => document
                .version
                .checked_add(1)
                .ok_or_else(|| fail(Failure::Limit))?,
            None => 1,
        };
        if previous.is_none() {
            self.transport
                .notify(
                    "textDocument/didOpen",
                    json!({
                        "textDocument":{"uri":uri, "languageId":language,
                            "version":version, "text":text}
                    }),
                )
                .await?;
        } else {
            let sync = &self.capabilities["textDocumentSync"];
            let kind = sync.as_u64().or_else(|| sync["change"].as_u64());
            let change = match kind {
                Some(1) => json!({"text":text}),
                Some(2) => json!({"text":text,"range":{
                    "start":{"line":0,"character":0},
                    "end":previous.expect("已打开文档").end
                }}),
                _ => return Err(fail(Failure::Unsupported)),
            };
            self.transport
                .notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument":{"uri":uri, "version":version},
                        "contentChanges":[change]
                    }),
                )
                .await?;
            let save = &self.capabilities["textDocumentSync"]["save"];
            if save == true || save.is_object() {
                self.transport
                    .notify(
                        "textDocument/didSave",
                        json!({
                            "textDocument":{"uri":uri}, "text":text
                        }),
                    )
                    .await?;
            }
        }
        self.diagnostics.remove(&uri);
        let lines = text.split('\n').collect::<Vec<_>>();
        let end = json!({"line":lines.len()-1,
            "character":lines.last().unwrap_or(&"").encode_utf16().count()});
        self.documents.insert(
            uri,
            Document {
                version,
                digest: digest.clone(),
                end: end.clone(),
            },
        );
        Ok(Document {
            version,
            digest,
            end,
        })
    }
    pub async fn query(
        &mut self,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let id = self.transport.request(method, params).await?;
        loop {
            let message = self.transport.read().await?;
            if message["id"] == id && message.get("method").is_none() {
                if message.get("error").is_some() {
                    return Err(fail(Failure::Remote));
                }
                return message
                    .get("result")
                    .cloned()
                    .ok_or_else(|| fail(Failure::Protocol));
            }
            self.notification(message).await?;
        }
    }
    async fn notification(&mut self, message: Value) -> Result<()> {
        if message["method"] == "textDocument/publishDiagnostics" {
            let params = &message["params"];
            let Some(uri) = params["uri"].as_str() else {
                return Err(fail(Failure::Protocol));
            };
            // 缺版本push无法绑定当前磁盘，保留为未缓存状态。
            if let Some(document) = self.documents.get(uri)
                && params["version"].as_i64()
                    == Some(i64::from(document.version))
                && params["diagnostics"].is_array()
            {
                self.diagnostics.insert(
                    uri.into(),
                    (document.version, params["diagnostics"].clone()),
                );
            }
            return Ok(());
        }
        if let Some(id) = message.get("id") {
            let result = match message["method"].as_str() {
                Some("workspace/configuration") => {
                    let count = message["params"]["items"]
                        .as_array()
                        .map_or(0, Vec::len);
                    Some(Value::Array(vec![Value::Null; count]))
                }
                Some("window/workDoneProgress/create") => Some(Value::Null),
                _ => None,
            };
            let response = match result {
                Some(result) => json!({"jsonrpc":"2.0", "id":id,
                    "result":result}),
                None => json!({"jsonrpc":"2.0", "id":id,
                    "error":{"code":-32601,"message":"unsupported"}}),
            };
            self.transport.send(response).await?;
        }
        Ok(())
    }
    pub async fn diagnostics(
        &mut self,
        uri: &str,
        version: i32,
    ) -> Result<Value> {
        if self.capabilities["diagnosticProvider"].is_object()
            || self.capabilities["diagnosticProvider"] == true
        {
            return self.pull_diagnostics(uri).await;
        }
        loop {
            if let Some((received, items)) = self.diagnostics.get(uri)
                && *received == version
            {
                return Ok(items.clone());
            }
            let message = self.transport.read().await?;
            self.notification(message).await?;
        }
    }
    async fn pull_diagnostics(&mut self, uri: &str) -> Result<Value> {
        let mut params = json!({"textDocument":{"uri":uri}});
        if let Some(previous) = self.pull.get(uri) {
            params["previousResultId"] = json!(previous.result_id);
        }
        if let Some(identifier) =
            self.capabilities["diagnosticProvider"]["identifier"].as_str()
        {
            params["identifier"] = json!(identifier);
        }
        let report = self.query("textDocument/diagnostic", params).await?;
        let items = match report["kind"].as_str() {
            Some("full") => report
                .get("items")
                .filter(|items| items.is_array())
                .cloned()
                .ok_or_else(|| fail(Failure::Protocol))?,
            Some("unchanged") => self
                .pull
                .get(uri)
                .map(|previous| previous.items.clone())
                .ok_or_else(|| fail(Failure::Protocol))?,
            _ => return Err(fail(Failure::Protocol)),
        };
        match report.get("resultId") {
            Some(Value::String(result_id)) => {
                self.pull.insert(
                    uri.into(),
                    PullReport {
                        result_id: result_id.clone(),
                        items: items.clone(),
                    },
                );
            }
            None if report["kind"] == "full" => {
                self.pull.remove(uri);
            }
            _ => return Err(fail(Failure::Protocol)),
        }
        Ok(items)
    }
}
pub(super) async fn disk(path: &Path) -> Result<String> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path).await?;
    if !file.metadata().await?.is_file() {
        return Err(fail(Failure::Document));
    }
    let mut bytes = Vec::new();
    file.take(2 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(fail(Failure::Limit));
    }
    String::from_utf8(bytes).map_err(|_| fail(Failure::Document))
}
pub(super) fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
pub(super) fn uri(path: &Path) -> Result<String> {
    url::Url::from_file_path(path)
        .map(String::from)
        .map_err(|_| fail(Failure::Uri))
}
