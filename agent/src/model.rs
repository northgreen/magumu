//! 统一模型事件与内置Chat Completions传输实现
//!
//! HTTP块不是SSE帧；需累计跨块UTF-8与工具参数，终态确认前不发布可执行调用。
//! 连接、响应头和读取空闲分别限时，不以请求总时限截断持续输出；日志不保存正文或密钥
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
use tracing::Instrument;
mod images;
mod replay;
mod responses;
pub(crate) mod token_estimate;
mod transport;
pub use replay::ModelReplay;
pub(crate) use replay::replay_domain;
pub use responses::ResponsesModel;

/// LocalSet 上运行的有所有权 future；可包含 Rc，不要求 Send
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T> + 'static>>;
/// 计数输入保留结构；只在原生 tokenizer 边缘构造待计数字符串。
/// 这里的 JSON 是供应商请求的估算表示，不是组件传输封包。
#[derive(Clone)]
pub enum TokenInput {
    /// 原始文本计数
    Text(String),
    /// 保留角色和调用结构的消息计数
    Messages(Vec<Message>),
    /// 工具定义计数
    Tools(Vec<ToolSpec>),
    /// 同一冻结请求，供校准前缀与费用准入共用。
    Request {
        /// 冻结请求中的消息序列。
        messages: Vec<Message>,
        /// 冻结请求中的工具定义。
        tools: Vec<ToolSpec>,
    },
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
/// 已构造的请求输入；调用方在Provider层解析模型默认值，适配器只编码最终输出上限
pub struct ModelRequest {
    /// 显式网络关联，穿过core调度及spawn边界；不编码进供应商JSON。
    #[serde(default)]
    pub audit: Option<crate::network_audit::Correlation>,
    /// 当前用途的显式推理覆盖；None继承模型参数，不改变工具权限。
    #[serde(default)]
    pub thinking: Option<magumu_knowledge::Thinking>,
    /// 持久会话缓存身份；None 不发送会话键。最终按 Provider/模型再次隔离。
    #[serde(default)]
    pub cache_key: Option<String>,
    /// 已完成权限过滤和预算投影的消息
    pub messages: Vec<Message>,
    /// 本次模型可见工具定义，不替代执行时授权
    pub tools: Vec<ToolSpec>,
    /// 最终请求上限；None表示没有可用的能力声明或显式上限，协议层可省略该参数
    pub output_limit: Option<usize>,
}
/// 模型流事实；Call 只在完整终态确认后才可执行
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", deny_unknown_fields)]
pub enum ModelEvent {
    /// 原 Adapter 有界续写状态，不能混入普通正文或诊断日志
    Replay(ModelReplay),
    /// 供应商报告的绝对用量快照，包含缓存分项；重复快照不应重复累加。
    UsageDetails(crate::ModelUsage),
    /// 正文增量，可在后续异常终态时保留
    Text(String),
    /// 已解析的工具调用
    Call(ToolCall),
    /// 供应商报告的实际用量
    Usage {
        /// 输入 token
        input: u64,
        /// 输出 token
        output: u64,
    },
    /// 无终态元数据的完成信号，按有无调用归一为 Stop/ToolUse
    Finished,
    /// 终态元数据；Finished保留给已有组件，消费者将其归一为Stop或ToolUse
    End(ModelFinish),
}
/// 可检查的供应商终止分类，异常分类禁止执行已收到的工具调用
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// 正常文本完成
    Stop,
    /// 达到输出上限，正文不完整
    Length,
    /// 正常交付工具批次
    ToolUse,
    /// 内容过滤导致提前结束
    ContentFilter,
    /// 供应商或协议异常终止
    Error,
    /// 已取消
    Aborted,
}
/// 供应商终态及有界原始原因；原始原因不写入诊断日志
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelFinish {
    /// 归一化终态分类
    pub reason: StopReason,
    /// 有限长度的供应商原因原文
    #[serde(default)]
    pub raw_reason: Option<String>,
}
impl ModelFinish {
    /// 正常 Stop/ToolUse 返回 None，Aborted 返回 Cancelled，其余为 ModelIncomplete
    pub fn error(&self) -> Option<Error> {
        match self.reason {
            StopReason::Stop | StopReason::ToolUse => None,
            StopReason::Aborted => Some(Error::Cancelled),
            _ => Some(Error::ModelIncomplete {
                reason: match self.reason {
                    StopReason::Length => "length：达到输出长度上限",
                    StopReason::ContentFilter => {
                        "content_filter：服务端内容过滤"
                    }
                    _ => "error：供应商异常结束",
                }
                .into(),
            }),
        }
    }
}
/// 本地异步模型能力；生产消费者通过组件客户端共享请求配额
pub trait Model {
    /// 对冻结 request 发布有界 events，取消须停止真实请求并收尾资源
    ///
    /// 返回 Ok 不替代事件终态；通道关闭/取消及传输错误必须明确传播
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>>;
    /// 固定 Unicode 标量公式；资源字节限制由各自边界保留。
    fn tokens(&self, text: &str) -> usize {
        token_estimate::text_tokens(text)
    }
    /// 冻结实际输入字段；宿主元数据与图片载荷排除在文本之外。
    fn token_input(&self, input: &TokenInput) -> Result<token_estimate::Input> {
        token_estimate::Input::portable(input)
    }
    /// 同步物化与摘要分片使用同一结构化基础公式。
    fn input_tokens(
        &self,
        messages: &[Message],
        tools: &[ToolSpec],
    ) -> Result<usize> {
        Ok(self
            .token_input(&TokenInput::Request {
                messages: messages.to_vec(),
                tools: tools.to_vec(),
            })?
            .base)
    }
    /// 生产客户端可沿 core 异步查询校准值；纯本地模型沿用同步基础。
    fn estimate(&self, input: TokenInput) -> LocalFuture<Result<usize>> {
        let result = self.token_input(&input).map(|input| input.base);
        Box::pin(async move { result })
    }
}
/// 纯本地演示模型，不访问网络或真实配置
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
                .iter()
                .rev()
                .find(|message| {
                    !message.content.starts_with("Runtime context (")
                })
                .cloned()
                .unwrap_or_else(|| Message::text("user", ""));
            if last.role == "user"
                && request.tools.iter().any(|t| t.name == "fs.list")
            {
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
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(Error::Cancelled),
                        _ = tokio::time::sleep(
                            std::time::Duration::from_millis(12)
                        ) => {}
                    }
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
/// 本地确定性事件脚本，不发网络；队列耗尽后返回简单完成回复
pub struct ScriptedModel(
    /// 按请求顺序消费的事件批次或错误
    pub RefCell<VecDeque<Result<Vec<ModelEvent>>>>,
);
impl Model for ScriptedModel {
    fn generate(
        &self,
        _: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let next = self.0.borrow_mut().pop_front().unwrap_or_else(|| {
            Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished])
        });
        Box::pin(async move {
            for event in next? {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    result = events.send(event) => {
                        result.map_err(|_| Error::Cancelled)?;
                    }
                }
            }
            Ok(())
        })
    }
}
/// 内置 Chat Completions SSE 适配器，分阶段限时并保留明确终态错误
#[derive(Clone)]
pub struct HttpModel {
    audit: Option<crate::network_audit::Client>,
    images: bool,
    attachments: Option<crate::AttachmentStore>,
    cache: crate::PromptCacheConfig,
    provider: String,
    client: reqwest::Client,
    endpoint: String,
    model: String,
    key: crate::credentials::Credentials,
    timeouts: crate::ModelTimeouts,
    parameters: serde_json::Value,
}
impl HttpModel {
    /// 根据连接配置创建客户端；凭据获取延迟至真实发送入口。
    ///
    /// 无效地址/超时/来源声明为 Configuration，获取失败为 Credential。
    pub fn new(config: &crate::HttpModelSettings) -> Result<Self> {
        config.timeouts.validate()?;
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
        let key = crate::credentials::Credentials::shared(
            &config.name,
            &config.endpoint,
            config.api_key_env.clone(),
            config.api_key.clone(),
        )?;
        // reqwest默认无总超时；连接和后续读取不共用绝对截止时间
        // 自动跳转会在一次审计attempt内产生额外HTTP；路由改变须显式处理。
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none());
        if let Some(timeout) = config.timeouts.connect_ms {
            builder = builder
                .connect_timeout(std::time::Duration::from_millis(timeout));
        }
        let client =
            builder.build().map_err(|e| Error::Model(e.to_string()))?;
        Ok(Self {
            audit: None,
            images: false,
            attachments: None,
            cache: crate::PromptCacheConfig::default(),
            provider: config.name.clone(),
            client,
            endpoint: config.endpoint.clone(),
            model: config.model.clone(),
            key,
            timeouts: config.timeouts.clone(),
            parameters: serde_json::json!({}),
        })
    }
}
impl Model for HttpModel {
    fn token_input(&self, input: &TokenInput) -> Result<token_estimate::Input> {
        if matches!(input, TokenInput::Text(_)) {
            return token_estimate::Input::portable(input);
        }
        let (messages, tools, complete) = token_estimate::parts(input);
        Ok(token_estimate::Input::encoded(
            self.encode_chat_messages(messages, false)?,
            token_estimate::tool_values(tools),
            crate::attachments::image_tokens(messages),
            complete,
        ))
    }
    fn generate(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let this = self.clone();
        static REQUEST_ID: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let request_id =
            REQUEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let model = self.model.chars().take(128).collect::<String>();
        let span = tracing::info_span!(
            "model_request",
            request_id,
            model = %model,
            messages = request.messages.len(),
            tools = request.tools.len(),
            output_limit = ?request.output_limit,
            connect_timeout_ms = self.timeouts.connect_ms,
            response_headers_timeout_ms = self.timeouts.response_headers_ms,
            read_idle_timeout_ms = self.timeouts.read_idle_ms,
        );
        Box::pin(
            async move {
                let started = std::time::Instant::now();
                tracing::info!(event = "model_request_started", "发起模型请求");
                let source = request.audit.clone().unwrap_or_default();
                let result = crate::network_audit::correlate(
                    source,
                    crate::network_audit::observe(
                        this.audit.as_ref(),
                        crate::network_audit::Purpose::Chat,
                        &this.endpoint,
                        |meter| async {
                            this.stream(request, events, meter, &cancel).await
                        },
                    ),
                )
                .await;
                let elapsed_ms = started.elapsed().as_millis() as u64;
                match &result {
                    Ok(()) => tracing::info!(
                        event = "model_request_completed",
                        elapsed_ms,
                        "模型流已完成"
                    ),
                    Err(Error::Cancelled) => tracing::info!(
                        event = "model_request_cancelled",
                        elapsed_ms,
                        "模型请求已取消"
                    ),
                    Err(error) => {
                        let http_status = match error {
                            Error::ModelHttp { status, .. } => Some(*status),
                            _ => None,
                        };
                        let (timeout_phase, timeout_ms) = match error {
                            Error::ModelTimeout { phase, timeout_ms } => {
                                (Some(phase.key()), Some(*timeout_ms))
                            }
                            _ => (None, None),
                        };
                        tracing::warn!(
                            event = "model_request_failed",
                            elapsed_ms,
                            error_kind = error.kind(),
                            http_status,
                            timeout_phase,
                            timeout_ms,
                            "模型请求失败；不记录响应正文"
                        );
                    }
                }
                result
            }
            .instrument(span),
        )
    }
}
impl HttpModel {
    /// 受管宿主注入同一Application的审计客户端；连接池身份保持原样。
    pub fn with_network_audit(
        mut self,
        audit: crate::network_audit::Client,
    ) -> Self {
        self.audit = Some(audit);
        self
    }
    /// 图片能力必须来自解析后的模型元数据；未知时保持拒绝
    pub fn with_image_input(mut self, enabled: bool) -> Self {
        self.images = enabled;
        self
    }
    /// 宿主可注入独立附件根，测试不访问用户附件
    pub fn with_attachment_store(
        mut self,
        store: crate::AttachmentStore,
    ) -> Self {
        self.attachments = Some(store);
        self
    }
    /// 配置 Adapter 的缓存兼容能力，不改变连接池或生成参数。
    pub fn with_prompt_cache(
        mut self,
        cache: crate::PromptCacheConfig,
    ) -> Self {
        self.cache = cache;
        self
    }
    pub(crate) fn for_model(
        mut self,
        model: String,
        parameters: serde_json::Value,
    ) -> Self {
        self.model = model;
        self.parameters = parameters;
        self
    }
    async fn stream(
        &self,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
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
        self.cache.apply(
            &mut body,
            &self.endpoint,
            &self.provider,
            request.cache_key.as_deref(),
        )?;
        let response = self
            .post(
                &body,
                request.cache_key.as_deref(),
                &mut diagnostics,
                &meter,
                cancel,
            )
            .await?;
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(Error::Cancelled),
            result = self.read_chat(response, request, events, meter, diagnostics) => result,
        }
    }
    async fn read_chat(
        &self,
        response: reqwest::Response,
        request: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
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
    async fn http_error(
        &self,
        response: reqwest::Response,
        diagnostics: &mut crate::model_diagnostics::StreamLog,
        meter: &crate::network_audit::Meter,
    ) -> Error {
        let status = response.status().as_u16();
        let retry_after_ms = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| {
                value
                    .parse::<u64>()
                    .ok()
                    .and_then(|seconds| seconds.checked_mul(1000))
                    .or_else(|| {
                        httpdate::parse_http_date(value).ok().map(|deadline| {
                            deadline
                                .duration_since(std::time::SystemTime::now())
                                .unwrap_or_default()
                                .as_millis()
                                .min(u64::MAX as u128)
                                as u64
                        })
                    })
            });
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        // 错误响应同样有界；不把密钥回显或无限日志写进持久化记录
        loop {
            let next = crate::model_timeouts::wait(
                self.timeouts.read_idle_ms,
                crate::ModelTimeoutPhase::ResponseBody,
                stream.next(),
            )
            .await;
            let chunk = match next {
                Ok(Some(Ok(chunk))) => chunk,
                Ok(Some(Err(error))) => {
                    diagnostics.transport(&error, "error_response_body");
                    break;
                }
                Err(Error::ModelTimeout { timeout_ms, .. }) => {
                    diagnostics.deadline("error_response_body", timeout_ms);
                    break;
                }
                _ => break,
            };
            meter.chunk(chunk.len());
            diagnostics.chunk(chunk.len());
            let remaining = 8192_usize.saturating_sub(body.len());
            body.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
            if body.len() == 8192 {
                break;
            }
        }
        meter
            .json(crate::network_audit::Direction::Response, &body)
            .await;
        let (code, message) = crate::retry_failure::http_detail(&body, None);
        Error::ModelHttp {
            status,
            code: code.map(String::into_boxed_str),
            message,
            retry_after_ms,
        }
    }
}
fn boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    let lf = buffer.windows(2).position(|v| v == b"\n\n").map(|i| (i, 2));
    let crlf = buffer
        .windows(4)
        .position(|v| v == b"\r\n\r\n")
        .map(|i| (i, 4));
    [lf, crlf].into_iter().flatten().min_by_key(|(i, _)| *i)
}
#[derive(Default)]
struct SseParser {
    names: BTreeMap<String, String>,
    calls: BTreeMap<u64, (String, String, String)>,
    finished: bool,
    finish: Option<ModelFinish>,
}
impl SseParser {
    async fn frame(
        &mut self,
        data: &str,
        events: &mpsc::Sender<ModelEvent>,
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
                .send(ModelEvent::UsageDetails(usage))
                .await
                .map_err(|_| Error::Cancelled)?;
        }
        let delta = &value["choices"][0]["delta"];
        if let Some(reason) = value["choices"][0]["finish_reason"].as_str() {
            self.finish = Some(ModelFinish {
                reason: match reason {
                    "stop" | "end" => StopReason::Stop,
                    "tool_calls" | "function_call" => StopReason::ToolUse,
                    "length" => StopReason::Length,
                    "content_filter" => StopReason::ContentFilter,
                    _ => StopReason::Error,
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
                .send(ModelEvent::Text(text.into()))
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
    async fn finish(
        &mut self,
        events: &mpsc::Sender<ModelEvent>,
    ) -> Result<()> {
        if self.finished {
            return Err(Error::Protocol("duplicate stream finish".into()));
        }
        self.finished = true;
        let finish = self.finish.take().unwrap_or(ModelFinish {
            reason: if self.calls.is_empty() {
                StopReason::Stop
            } else {
                StopReason::ToolUse
            },
            raw_reason: None,
        });
        let failure = finish.error();
        events
            .send(ModelEvent::End(finish))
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
/// 模型别名到本地能力句柄的集合；生产句柄应复用应用组件配额
pub type Models = BTreeMap<String, Rc<dyn Model>>;

#[cfg(test)]
mod error_tests {
    use super::*;
    #[tokio::test]
    async fn provider_finish_reasons_are_normalized_and_preserve_raw_identity()
    {
        for (raw, reason) in [
            ("stop", StopReason::Stop),
            ("end", StopReason::Stop),
            ("length", StopReason::Length),
            ("tool_calls", StopReason::ToolUse),
            ("function_call", StopReason::ToolUse),
            ("content_filter", StopReason::ContentFilter),
            ("network_error", StopReason::Error),
            ("custom_provider_failure", StopReason::Error),
        ] {
            let mut parser = SseParser::default();
            let (tx, mut rx) = mpsc::channel(8);
            parser
                .frame(
                    &json!({"choices":[{"delta":{},"finish_reason":raw}]})
                        .to_string(),
                    &tx,
                )
                .await
                .unwrap();
            let result = parser.finish(&tx).await;
            let ModelEvent::End(finish) = rx.recv().await.unwrap() else {
                panic!("missing end metadata")
            };
            assert_eq!(finish.reason, reason);
            assert_eq!(finish.raw_reason.as_deref(), Some(raw));
            assert_eq!(result.is_err(), finish.error().is_some());
        }
    }
    #[tokio::test]
    async fn reflected_credentials_are_redacted_before_errors_leave_adapter() {
        tokio::task::LocalSet::new()
            .run_until(async {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let server = tokio::task::spawn_local(async move {
                    let (mut socket, _) = listener.accept().await.unwrap();
                    let mut buffer = [0; 8192];
                    let _ = socket.read(&mut buffer).await.unwrap();
                    let body = concat!(
                        r#"{"error":{"code":"test-only-credential","message":"#,
                        r#""Rejected Bearer test-only-credential"}}"#
                    );
                    socket
                        .write_all(
                            format!(
                                "HTTP/1.1 401 Unauthorized\r\nContent-Length: {}\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await
                        .unwrap();
                });
                let model = HttpModel {
                    audit: None,
                    images: false,
                    attachments: None,
                    cache: Default::default(),
                    provider: "test".into(),
                    parameters: serde_json::json!({}),
                    timeouts: Default::default(),
                    client: reqwest::Client::new(),
                    endpoint: format!("http://{address}"),
                    model: "test".into(),
                    key: crate::credentials::Credentials::new(None, Some(
                        crate::credentials::CredentialSource::Literal("test-only-credential".into())
                    )).unwrap(),
                };
                let (tx, _) = mpsc::channel(1);
                let error = model
                    .generate(
                        ModelRequest {
                            audit: None,
                            thinking: None,
                            cache_key: None,
                            messages: vec![],
                            tools: vec![],
                            output_limit: Some(1),
                        },
                        tx,
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap_err();
                let stored = serde_json::to_string(&error).unwrap();
                assert!(!stored.contains("test-only-credential"));
                assert!(stored.contains("[REDACTED]"));
                assert!(!format!("{error:?}").contains("credential"));
                assert!(
                    !format!("{:?}", crate::RetryFailure::new(&error, false))
                        .contains("credential")
                );
                assert!(matches!(error, Error::ModelHttp { code: None, .. }));
                server.await.unwrap();
            })
            .await;
    }
}
