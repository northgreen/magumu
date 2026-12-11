//! 无服务端会话的 Responses Adapter；终态由 response.* 决定
use super::*;
mod encode;
mod parser;
use parser::Parser;

/// 独立 Responses 模型，共享 HTTP 连接、时限及宿主请求预算
#[derive(Clone)]
pub(crate) struct ResponsesModel(pub(crate) HttpModel);
impl ResponsesModel {
    /// 仅创建连接客户端，生成仍须经应用 ModelService
    pub fn new(settings: &crate::HttpModelSettings) -> Result<Self> {
        Ok(Self(HttpModel::new(settings)?))
    }
    /// 与冻结的远端模型及缓存策略绑定
    pub(crate) fn configured(
        mut self,
        model: String,
        parameters: Value,
        cache: crate::PromptCacheConfig,
    ) -> Self {
        self.0 = self.0.for_model(model, parameters).with_prompt_cache(cache);
        self
    }
    fn domain(&self) -> String {
        super::replay::replay_domain(
            "openai-responses",
            &self.0.provider,
            &self.0.endpoint,
            &self.0.model,
        )
    }
    async fn stream(
        &self,
        request: PreparedInput,
        events: mpsc::Sender<StreamEvent>,
        meter: crate::network_audit::Meter,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let body = self.body(&request)?;
        let cache_scope =
            crate::prompt_cache::audit_cache_scope(request.audit.as_ref());
        let mut log = crate::model_diagnostics::StreamLog::new();
        let response = self
            .0
            .post(&body, cache_scope.as_deref(), &mut log, &meter, cancel)
            .await?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = self.read_response(response,
                request,
                events,
                meter,
                log) => result,
        }
    }
    async fn read_response(
        &self,
        response: reqwest::Response,
        request: PreparedInput,
        events: mpsc::Sender<StreamEvent>,
        meter: crate::network_audit::Meter,
        mut log: crate::model_diagnostics::StreamLog,
    ) -> Result<()> {
        let mut stream = response.bytes_stream();
        let mut parser = Parser::new(&request.tools, self.domain());
        let mut buffer = Vec::new();
        while let Some(chunk) = crate::model_timeouts::wait(
            self.0.timeouts.read_idle_ms,
            crate::ModelTimeoutPhase::ResponseBody,
            stream.next(),
        )
        .await
        .inspect_err(|error| {
            if let Error::ModelTimeout { timeout_ms, .. } = error {
                log.deadline("response_body", *timeout_ms);
            }
        })? {
            let chunk = chunk.map_err(|error| {
                log.transport(&error, "response_body");
                Error::ModelTransport {
                    phase: crate::ModelTimeoutPhase::ResponseBody,
                }
            })?;
            meter.chunk(chunk.len());
            log.chunk(chunk.len());
            buffer.extend_from_slice(&chunk);
            log.pending = buffer.len();
            if buffer.len() > 1_048_576 {
                log.protocol("frame_buffer", "frame_limit");
                return Err(Error::Protocol("Responses SSE帧超过1MiB".into()));
            }
            if drain_frames(&mut buffer, &mut parser, &events, &meter, &mut log)
                .await?
            {
                log.completed = true;
                return Ok(());
            }
        }
        log.protocol("eof", "missing_terminal");
        Err(Error::Protocol("Responses流缺少终态".into()))
    }
}
async fn drain_frames(
    buffer: &mut Vec<u8>,
    parser: &mut Parser,
    events: &mpsc::Sender<StreamEvent>,
    meter: &crate::network_audit::Meter,
    log: &mut crate::model_diagnostics::StreamLog,
) -> Result<bool> {
    while let Some((index, size)) = boundary(buffer) {
        let frame = buffer.drain(..index + size).collect();
        log.pending = buffer.len();
        let frame = String::from_utf8(frame).map_err(|_| {
            log.protocol("frame_utf8", "Protocol");
            Error::Protocol("Responses SSE UTF-8无效".into())
        })?;
        let data = frame
            .lines()
            .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
            .collect::<Vec<_>>()
            .join("\n");
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        log.frames = log.frames.saturating_add(1);
        meter.frame(data.as_bytes()).await;
        let completed =
            parser.frame(&data, events).await.inspect_err(|error| {
                log.protocol("responses_event", error.kind());
            })?;
        if completed {
            return Ok(true);
        }
    }
    Ok(false)
}
impl Transport for ResponsesModel {
    fn token_input(&self, input: &TokenInput) -> Result<token_estimate::Input> {
        if matches!(input, TokenInput::Text(_)) {
            return token_estimate::Input::portable(input);
        }
        let (messages, tools, complete) = token_estimate::parts(input);
        self.0.check_images(messages)?;
        let mut values = Vec::new();
        for message in messages {
            self.message(message, &mut values, false)?;
        }
        Ok(token_estimate::Input::encoded(
            values,
            token_estimate::tool_values(tools),
            crate::attachments::image_tokens(messages),
            complete,
        ))
    }
    fn generate(
        &self,
        request: PreparedInput,
        events: mpsc::Sender<StreamEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let this = self.clone();
        Box::pin(async move {
            let source = request.audit.clone().unwrap_or_default();
            crate::network_audit::correlate(
                source,
                crate::network_audit::observe(
                    this.0.audit.as_ref(),
                    crate::network_audit::Purpose::Responses,
                    &this.0.endpoint,
                    |meter| async {
                        this.stream(request, events, meter, &cancel).await
                    },
                ),
            )
            .await
        })
    }
}
