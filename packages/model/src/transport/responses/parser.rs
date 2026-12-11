//! Responses 事件状态机；只有可信 completed 后才发布工具
use super::*;
mod items;

pub(super) struct Parser {
    names: BTreeMap<String, String>,
    domain: String,
    text: BTreeMap<(u64, u64), String>,
    items: BTreeMap<u64, Value>,
    done: std::collections::BTreeSet<u64>,
    arguments: BTreeMap<u64, items::Arguments>,
    total: usize,
}
impl Parser {
    pub(super) fn new(tools: &[Function], domain: String) -> Self {
        Self {
            names: tools
                .iter()
                .map(|t| (wire_name(&t.name), t.name.clone()))
                .collect(),
            domain,
            text: BTreeMap::new(),
            items: BTreeMap::new(),
            done: Default::default(),
            arguments: BTreeMap::new(),
            total: 0,
        }
    }
    pub(super) async fn frame(
        &mut self,
        data: &str,
        events: &mpsc::Sender<StreamEvent>,
    ) -> Result<bool> {
        let value: Value = serde_json::from_str(data)
            .map_err(|_| Error::Protocol("Responses事件JSON无效".into()))?;
        match value["type"].as_str() {
            Some("response.output_text.delta" | "response.refusal.delta") => {
                self.delta(&value, events).await?;
            }
            Some("response.output_item.added") => self.item(&value, false)?,
            Some("response.output_item.done") => self.item(&value, true)?,
            Some("response.function_call_arguments.delta") => {
                self.argument(&value, false)?
            }
            Some("response.function_call_arguments.done") => {
                self.argument(&value, true)?
            }
            Some(
                "response.completed"
                | "response.incomplete"
                | "response.failed",
            ) => {
                self.finish(&value, events).await?;
                return Ok(true);
            }
            Some("error") => {
                return Err(Error::ModelIncomplete {
                    reason: "Responses error事件".into(),
                });
            }
            // 这些生命周期与推理展示事件由终态output完整回放。
            Some(
                "response.created"
                | "response.in_progress"
                | "response.queued"
                | "response.content_part.added"
                | "response.content_part.done"
                | "response.output_text.done"
                | "response.refusal.done"
                | "response.reasoning_summary_part.added"
                | "response.reasoning_summary_part.done"
                | "response.reasoning_summary_text.delta"
                | "response.reasoning_summary_text.done"
                | "response.reasoning_text.delta"
                | "response.reasoning_text.done",
            ) => {}
            // response.* 扩展仅作旁路通知；成功仍由 completed 校验，
            // EOF、正式错误终态与已知事件的结构错误保留原有失败语义。
            Some(kind) if extension_event(kind) => {}
            Some(kind) => {
                let redacted = crate::credentials::redact(kind);
                let preview: String = redacted.chars().take(128).collect();
                return Err(Error::Protocol(format!(
                    "Responses事件type格式或命名空间无效：\
                    type={preview:?} bytes={}",
                    kind.len()
                )));
            }
            None => {
                return Err(Error::Protocol(
                    "Responses事件type须为非空字符串".into(),
                ));
            }
        }
        Ok(false)
    }
    async fn delta(
        &mut self,
        value: &Value,
        events: &mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        let delta = value["delta"]
            .as_str()
            .ok_or_else(|| Error::Protocol("Responses正文增量无效".into()))?;
        self.total = self.total.saturating_add(delta.len());
        if self.total > 2_097_152 {
            return Err(Error::Protocol("Responses正文超过2MiB".into()));
        }
        let key = (
            index(value, "output_index")?,
            index(value, "content_index")?,
        );
        self.text.entry(key).or_default().push_str(delta);
        send(events, StreamEvent::Text(delta.into())).await
    }
    async fn finish(
        &mut self,
        event: &Value,
        events: &mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        let response = &event["response"];
        let finish = terminal(event)?;
        if let Some(usage) = usage(&response["usage"])? {
            send(events, StreamEvent::UsageDetails(usage)).await?;
        }
        if let Some(error) = finish.error() {
            if let Some(items) = response["output"].as_array() {
                self.complete_text(items, events).await?;
            }
            send(events, StreamEvent::End(finish)).await?;
            return Err(error);
        }
        let items = response["output"]
            .as_array()
            .ok_or_else(|| Error::Protocol("Responses终态缺少output".into()))?;
        self.publish_completed(items, events).await
    }
    /// 完整校验终态后再补发正文、重放状态和工具，保留先前可信增量。
    async fn publish_completed(
        &self,
        items: &[Value],
        events: &mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        self.validate_items(items)?;
        let replay = replay(items, self.domain.clone())?;
        let calls = self.calls(items)?;
        self.complete_text(items, events).await?;
        send(events, StreamEvent::Replay(replay)).await?;
        for call in calls {
            send(events, StreamEvent::Call(call)).await?;
        }
        send(
            events,
            StreamEvent::End(StreamFinish {
                reason: if items.iter().any(|i| i["type"] == "function_call") {
                    StreamStop::ToolUse
                } else {
                    StreamStop::Stop
                },
                raw_reason: Some("completed".into()),
            }),
        )
        .await
    }
    fn calls(&self, items: &[Value]) -> Result<Vec<FunctionCall>> {
        let mut calls = Vec::new();
        let mut ids = std::collections::BTreeSet::new();
        for item in items.iter().filter(|i| i["type"] == "function_call") {
            let id = required(item, "call_id")?;
            let wire = required(item, "name")?;
            if calls.len() >= 64
                || !ids.insert(id)
                || item["status"] != "completed"
            {
                return Err(Error::Protocol(
                    "Responses工具未完成或身份重复".into(),
                ));
            }
            let arguments = serde_json::from_str(required(item, "arguments")?)
                .map_err(|_| Error::Protocol("Responses工具JSON无效".into()))?;
            calls.push(FunctionCall {
                id: id.into(),
                name: self
                    .names
                    .get(wire)
                    .cloned()
                    .unwrap_or_else(|| wire.into()),
                arguments,
            });
        }
        Ok(calls)
    }
    async fn complete_text(
        &self,
        items: &[Value],
        events: &mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        for (i, item) in items.iter().enumerate() {
            let Some(parts) = item["content"].as_array() else {
                continue;
            };
            for (j, part) in parts.iter().enumerate() {
                let text = match part["type"].as_str() {
                    Some("output_text") => required(part, "text")?,
                    Some("refusal") => required(part, "refusal")?,
                    _ => continue,
                };
                let streamed = self
                    .text
                    .get(&(i as u64, j as u64))
                    .map(String::as_str)
                    .unwrap_or("");
                let suffix = text.strip_prefix(streamed).ok_or_else(|| {
                    Error::Protocol("Responses终态正文与增量冲突".into())
                })?;
                if !suffix.is_empty() {
                    send(events, StreamEvent::Text(suffix.into())).await?;
                }
            }
        }
        Ok(())
    }
}
/// 仅接收 Responses 命名空间的有界扩展标识，拒绝正文或控制字符。
fn extension_event(kind: &str) -> bool {
    kind.len() <= 128
        && kind.strip_prefix("response.").is_some_and(|suffix| {
            suffix.split('.').all(|part| {
                !part.is_empty()
                    && part.bytes().all(|byte| {
                        byte.is_ascii_lowercase()
                            || byte.is_ascii_digit()
                            || byte == b'_'
                    })
            })
        })
}
fn index(value: &Value, key: &str) -> Result<u64> {
    value[key]
        .as_u64()
        .filter(|i| *i < 128)
        .ok_or_else(|| Error::Protocol("Responses输出索引无效".into()))
}
fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| Error::Protocol(format!("Responses缺少{key}")))
}
async fn send(
    events: &mpsc::Sender<StreamEvent>,
    event: StreamEvent,
) -> Result<()> {
    events.send(event).await.map_err(|_| Error::Cancelled)
}
fn terminal(event: &Value) -> Result<StreamFinish> {
    let response = &event["response"];
    let status = required(response, "status")?;
    if event["type"] != format!("response.{status}") {
        return Err(Error::Protocol("Responses终态与status冲突".into()));
    }
    let raw = if status == "incomplete" {
        response["incomplete_details"]["reason"]
            .as_str()
            .unwrap_or("unknown")
    } else {
        status
    };
    Ok(StreamFinish {
        reason: match (status, raw) {
            ("completed", _) => StreamStop::Stop,
            ("incomplete", "max_output_tokens") => StreamStop::Length,
            ("incomplete", "content_filter") => StreamStop::ContentFilter,
            _ => StreamStop::Error,
        },
        raw_reason: Some(raw.chars().take(128).collect()),
    })
}
fn replay(items: &[Value], domain: String) -> Result<ReplayState> {
    let summary = items
        .iter()
        .filter(|i| i["type"] == "reasoning")
        .filter_map(|i| i["summary"].as_array())
        .flatten()
        .filter_map(|s| s["text"].as_str().map(str::to_owned))
        .collect();
    let replay = ReplayState {
        domain,
        items: items.to_vec(),
        summary,
    };
    replay.validate(&replay.domain)?;
    Ok(replay)
}
fn optional_count(value: &Value) -> Result<Option<u64>> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_u64()
        .map(Some)
        .ok_or_else(|| Error::Protocol("Responses用量分项必须为u64".into()))
}
fn usage(value: &Value) -> Result<Option<crate::ModelUsage>> {
    if value.is_null() {
        return Ok(None);
    }
    let count = |key| {
        value[key]
            .as_u64()
            .ok_or_else(|| Error::Protocol("Responses用量必须为u64".into()))
    };
    let usage = crate::ModelUsage {
        input: count("input_tokens")?,
        output: count("output_tokens")?,
        cache_read: optional_count(
            &value["input_tokens_details"]["cached_tokens"],
        )?,
        cache_write: None,
        reasoning: optional_count(
            &value["output_tokens_details"]["reasoning_tokens"],
        )?,
    };
    usage.validate()?;
    Ok(Some(usage))
}
