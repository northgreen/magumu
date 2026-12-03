//! 统一模型事件与内置Chat Completions传输实现
//!
//! HTTP块不是SSE帧；需累计跨块UTF-8与工具参数，终态确认前不发布可执行调用。
//! 连接、响应头和读取空闲分别限时，不以请求总时限截断持续输出；日志不保存正文或密钥
use crate::{Error, Result};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;
mod chat;
mod chat_parser;
mod images;
use chat_parser::SseParser;
mod replay;
mod responses;
pub(crate) mod token_estimate;
mod transport;
pub(crate) use replay::ReplayState;
pub(crate) use responses::ResponsesModel;

use crate::projection::Transport;
use crate::projection::{
    Function, FunctionCall, InputMessage, PreparedInput, StreamEvent,
    StreamFinish, StreamStop, TokenInput,
};
use composition_compat::LocalFuture;
#[derive(Clone)]
pub(crate) struct HttpModel {
    audit: Option<crate::network_audit::Client>,
    images: bool,
    attachments: Option<crate::attachments::Payloads>,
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
impl Transport for HttpModel {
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
        request: PreparedInput,
        events: mpsc::Sender<StreamEvent>,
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
    pub(crate) fn with_payloads(
        mut self,
        store: crate::attachments::Payloads,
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
fn wire_name(name: &str) -> String {
    // Hex encoding is collision-free and conforms to provider function names.
    format!(
        "t_{}",
        name.bytes().map(|b| format!("{b:02x}")).collect::<String>()
    )
}
