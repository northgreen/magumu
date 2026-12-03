//! Chat事件状态机：完整终态校验之后才交付工具调用。
use super::*;
#[derive(Default)]
pub(super) struct SseParser {
    pub(super) names: BTreeMap<String, String>,
    pub(super) calls: BTreeMap<u64, (String, String, String)>,
    pub(super) finished: bool,
    pub(super) finish: Option<StreamFinish>,
}
impl SseParser {
    pub(super) async fn frame(
        &mut self,
        data: &str,
        events: &mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        let value: Value = serde_json::from_str(data)
            .map_err(|e| Error::Protocol(e.to_string()))?;
        if let Some(error) = value.get("error") {
            return Err(Error::Model(
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("provider error")
                    .into(),
            ));
        }
        if let Some(usage) = value.get("usage")
            && let Some(usage) = crate::ModelUsage::parse(usage)?
        {
            tracing::debug!(
                event = "model_usage",
                input_tokens = usage.input,
                output_tokens = usage.output,
                cache_read_tokens = usage.cache_read,
                cache_write_tokens = usage.cache_write,
                "收到供应商用量快照"
            );
            events
                .send(StreamEvent::UsageDetails(usage))
                .await
                .map_err(|_| Error::Cancelled)?;
        }
        let delta = &value["choices"][0]["delta"];
        if let Some(reason) = value["choices"][0]["finish_reason"].as_str() {
            self.finish = Some(StreamFinish {
                reason: match reason {
                    "stop" | "end" => StreamStop::Stop,
                    "tool_calls" | "function_call" => StreamStop::ToolUse,
                    "length" => StreamStop::Length,
                    "content_filter" => StreamStop::ContentFilter,
                    _ => StreamStop::Error,
                },
                raw_reason: Some(reason.chars().take(128).collect()),
            });
            tracing::info!(
                event = "model_finish_reason",
                finish_reason = match reason {
                    "stop" => "stop",
                    "tool_calls" => "tool_calls",
                    "function_call" => "function_call",
                    "length" => "length",
                    "content_filter" => "content_filter",
                    _ => "unknown",
                },
                "收到模型结束原因"
            );
        }
        if let Some(text) = delta["content"].as_str() {
            events
                .send(StreamEvent::Text(text.into()))
                .await
                .map_err(|_| Error::Cancelled)?;
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for call in calls {
                let index = call["index"].as_u64().ok_or_else(|| {
                    Error::Protocol("missing tool index".into())
                })?;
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
                    return Err(Error::Protocol(
                        "tool arguments exceed 1MiB".into(),
                    ));
                }
            }
        }
        Ok(())
    }
    pub(super) async fn finish(
        &mut self,
        events: &mpsc::Sender<StreamEvent>,
    ) -> Result<()> {
        if self.finished {
            return Err(Error::Protocol("duplicate stream finish".into()));
        }
        self.finished = true;
        let finish = self.finish.take().unwrap_or(StreamFinish {
            reason: if self.calls.is_empty() {
                StreamStop::Stop
            } else {
                StreamStop::ToolUse
            },
            raw_reason: None,
        });
        let failure = finish.error();
        events
            .send(StreamEvent::End(finish))
            .await
            .map_err(|_| Error::Cancelled)?;
        // 必须先判定完整性，截断工具参数也不能作为可执行调用发布
        if let Some(error) = failure {
            return Err(error);
        }
        for (_, (id, wire, args)) in std::mem::take(&mut self.calls) {
            let name = self.names.get(&wire).cloned().unwrap_or(wire);
            if id.is_empty() || name.is_empty() {
                return Err(Error::Protocol("incomplete tool call".into()));
            }
            let arguments = serde_json::from_str(&args).map_err(|e| {
                Error::Protocol(format!("invalid tool JSON: {e}"))
            })?;
            events
                .send(StreamEvent::Call(FunctionCall {
                    id,
                    name,
                    arguments,
                }))
                .await
                .map_err(|_| Error::Cancelled)?;
        }
        events
            .send(StreamEvent::Finished)
            .await
            .map_err(|_| Error::Cancelled)?;
        Ok(())
    }
}
