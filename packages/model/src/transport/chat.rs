//! Chat请求组装和SSE读取保留分阶段时限及原字节限额。
use super::*;
impl HttpModel {
    pub(super) async fn stream(
        &self,
        request: PreparedInput,
        events: mpsc::Sender<StreamEvent>,
        meter: crate::network_audit::Meter,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let mut diagnostics = crate::model_diagnostics::StreamLog::new();
        let messages = self.chat_messages(&request.messages)?;
        let mut body =
            json!({"model":self.model,"messages":messages,"stream":true});
        if let Some(limit) = request.output_limit {
            body["max_tokens"] = json!(limit);
        }
        if let Some(parameters) = self.parameters.as_object() {
            for (key, value) in parameters {
                body[key] = value.clone();
            }
        }
        if let Some(thinking) = &request.thinking {
            body["reasoning_effort"] = thinking.effort().into();
        }
        if !request.tools.is_empty() {
            let tools = request
                .tools
                .iter()
                .map(|tool| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": wire_name(&tool.name),
                            "description": tool.description,
                            "parameters": tool.input,
                        },
                    })
                })
                .collect::<Vec<_>>();
            body["tools"] = json!(tools);
        }
        let cache_scope =
            crate::prompt_cache::audit_cache_scope(request.audit.as_ref());
        self.cache.apply(
            &mut body,
            &self.endpoint,
            &self.provider,
            cache_scope.as_deref(),
        )?;
        let response = self
            .post(
                &body,
                cache_scope.as_deref(),
                &mut diagnostics,
                &meter,
                cancel,
            )
            .await?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = self.read_chat(response,
                request,
                events,
                meter,
                diagnostics) => result,
        }
    }
    async fn read_chat(
        &self,
        response: reqwest::Response,
        request: PreparedInput,
        events: mpsc::Sender<StreamEvent>,
        meter: crate::network_audit::Meter,
        mut diagnostics: crate::model_diagnostics::StreamLog,
    ) -> Result<()> {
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
        // 每次等待下一个块都重新计时，持续输出没有总时限
        while let Some(chunk) = crate::model_timeouts::wait(
            self.timeouts.read_idle_ms,
            crate::ModelTimeoutPhase::ResponseBody,
            stream.next(),
        )
        .await
        .inspect_err(|error| {
            if let Error::ModelTimeout { phase, timeout_ms } = error {
                diagnostics.deadline(phase.key(), *timeout_ms);
            }
        })? {
            let chunk = chunk.map_err(|error| {
                diagnostics.transport(&error, "response_body");
                Error::ModelTransport {
                    phase: crate::ModelTimeoutPhase::ResponseBody,
                }
            })?;
            meter.chunk(chunk.len());
            diagnostics.chunk(chunk.len());
            buffer.extend_from_slice(&chunk);
            diagnostics.pending = buffer.len();
            if buffer.len() > 1_048_576 {
                diagnostics.protocol("frame_buffer", "frame_limit");
                return Err(Error::Protocol("SSE frame exceeds 1MiB".into()));
            }
            while let Some((index, len)) = boundary(&buffer) {
                diagnostics.frames = diagnostics.frames.saturating_add(1);
                let frame_bytes = buffer.drain(..index + len).collect();
                diagnostics.pending = buffer.len();
                let frame = String::from_utf8(frame_bytes).map_err(|e| {
                    diagnostics.protocol("frame_utf8", "invalid_utf8");
                    Error::Protocol(e.to_string())
                })?;
                let data = frame
                    .lines()
                    .filter_map(|s| {
                        s.strip_prefix("data:").map(str::trim_start)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if data == "[DONE]" {
                    parser.finish(&events).await.inspect_err(|error| {
                        diagnostics.protocol("finish", error.kind());
                    })?;
                    diagnostics.completed = true;
                    return Ok(());
                }
                if !data.is_empty() {
                    meter.frame(data.as_bytes()).await;
                    parser.frame(&data, &events).await.inspect_err(
                        |error| {
                            diagnostics.protocol("frame_payload", error.kind());
                        },
                    )?;
                }
            }
        }
        diagnostics.protocol("eof", "missing_done");
        Err(Error::Protocol("model stream ended without [DONE]".into()))
    }
}
