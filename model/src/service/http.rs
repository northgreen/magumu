//! 有界HTTP能力：只接收中立载荷与显式来源授权，语义解码留在调用方。
use super::*;
use crate::network_audit::{Direction, Meter, Purpose};
use composition_compat::Bytes;
use magumu_agent::execution::CallFailure;
use tokio_util::sync::CancellationToken;

/// JSON HTTP 响应正文的受管语义校验能力，在审计结束前执行。
pub struct HttpValidator(pub Handler<Bytes, ()>);
#[component_interface(
    namespace = "model",
    name = "http_validator",
    version = 1,
    portable
)]
impl HttpValidator {
    /// 在传入的调用上下文中校验完整有界正文，返回处理器的显式失败。
    pub async fn validate(
        &self,
        context: CallContext,
        body: Bytes,
    ) -> composition_compat::Result<CallResult<()>> {
        (self.0)(context, body).await
    }
}

#[derive(Clone, ComponentValue, PortableValue)]
#[component_value(name = "model.http_request", version = 1)]
/// 工厂提供的有界 HTTP 请求；发送前均执行显式准入与来源校验。
pub enum HttpRequest {
    /// 对授权来源执行匿名 HEAD，以 Discovery 用途审计且仅返回状态码。
    Head {
        /// 目标 HTTP(S) URL，须无用户凭据与片段。
        endpoint: String,
        /// 允许访问的规范 ASCII 来源列表，按完整来源精确匹配。
        origins: Vec<String>,
    },
    /// 使用 Provider 连接配置向同来源地址发送 JSON POST。
    Json {
        /// 工厂中已配置的 Provider 名称，决定凭据、超时与并发槽。
        provider: String,
        /// 与 Provider 端点同来源的 HTTP(S) URL，须无用户凭据与片段。
        endpoint: String,
        /// 审计用途，此入口仅接受 Embedding 或 Rerank。
        purpose: Purpose,
        /// 可转换为 JSON 的中立请求载荷。
        body: Data,
        /// 响应正文累计读取上限，单位为字节，取值 1..=16777216。
        max_bytes: u32,
    },
}
#[derive(Clone, Debug, ComponentValue, PortableValue)]
#[component_value(name = "model.http_reply", version = 1)]
/// 有界 HTTP 传输结果；JSON 错误状态通过领域失败返回。
pub struct HttpReply {
    /// 真实 HTTP 状态码；HEAD 可返回任意服务器状态。
    pub status: u16,
    /// 已完整读取的响应字节；HEAD 始终返回空正文。
    pub body: Bytes,
}

pub(super) async fn request(
    factory: &Factory,
    context: CallContext,
    request: HttpRequest,
    admission: ServiceRef<Admission>,
    control: Control,
    validator: Option<ServiceRef<HttpValidator>>,
) -> composition_compat::Result<CallResult<HttpReply>> {
    let context = &context;
    let control = &control;
    super::control::controlled(context, control, |cancel| async move {
        execute(
            factory, context, request, admission, control, &cancel, validator,
        )
        .await
    })
    .await
}
async fn execute(
    factory: &Factory,
    context: &CallContext,
    request: HttpRequest,
    admission: ServiceRef<Admission>,
    control: &Control,
    cancel: &CancellationToken,
    validator: Option<ServiceRef<HttpValidator>>,
) -> CallResult<HttpReply> {
    let provider = match &request {
        HttpRequest::Json { provider, .. } => Some(
            factory
                .0
                .providers
                .iter()
                .find(|value| &value.name == provider)
                .ok_or_else(|| {
                    Error::Configuration("HTTP Provider不存在".into())
                        .into_call_failure()
                })?,
        ),
        HttpRequest::Head { .. } => None,
    };
    let quota = provider.and_then(|value| factory.0.quotas.get(&value.name));
    let _permit = match quota {
        Some(quota) => Some(tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(CallFailure::cancelled()),
            permit = quota.acquire() => permit.map_err(|_| {
                Error::Protocol("Provider并发槽关闭".into())
                    .into_call_failure()
            })?,
        }),
        None => None,
    };
    let audit = AdmissionClient::new(admission.object, context.clone())
        .map_err(CallFailure::managed)?
        .admit(
            Attempt {
                model: provider.map_or_else(
                    || "http.head".into(),
                    |value| value.name.clone(),
                ),
                request: crate::network_audit::next_request().to_string(),
                ordinal: 1,
            },
            control.clone(),
        )
        .await
        .map_err(CallFailure::managed)??;
    if cancel.is_cancelled() {
        return Err(CallFailure::cancelled());
    }
    let rejected = Rc::new(std::cell::RefCell::new(None));
    let saved = rejected.clone();
    let result = match request {
        HttpRequest::Head { endpoint, origins } => {
            if !crate::edge::is_http(&endpoint)
                || !crate::edge::allowed_endpoint(&endpoint, &origins, false)
            {
                return Err(Error::InvalidArguments(
                    "HTTP origin授权拒绝".into(),
                )
                .into_call_failure());
            }
            let target = endpoint.clone();
            // HEAD是有界外部状态发现，沿既有Discovery用途审计。
            crate::network_audit::correlate(
                audit,
                crate::network_audit::observe(
                    factory.0.audit.as_ref(),
                    Purpose::Discovery,
                    &endpoint,
                    |meter| async move {
                        send(
                            PreparedHttpRequest {
                                client: &factory.0.http,
                                endpoint: &target,
                                body: None,
                                max_bytes: 0,
                                key: None,
                                timeouts: &crate::ModelTimeouts::default(),
                            },
                            &meter,
                            cancel,
                        )
                        .await
                    },
                ),
            )
            .await
        }
        HttpRequest::Json {
            endpoint,
            purpose,
            body,
            max_bytes,
            ..
        } => {
            let provider = provider.expect("JSON边界已解析Provider");
            let origins =
                vec![crate::edge::origin(&provider.endpoint).ok_or_else(
                    || {
                        Error::Configuration("Provider.endpoint".into())
                            .into_call_failure()
                    },
                )?];
            if !(1..=16_777_216).contains(&max_bytes)
                || !matches!(purpose, Purpose::Embedding | Purpose::Rerank)
                || !crate::edge::is_http(&endpoint)
                || !crate::edge::allowed_endpoint(&endpoint, &origins, false)
            {
                return Err(Error::InvalidArguments("HTTP请求边界无效".into())
                    .into_call_failure());
            }
            let body = body.into_json().map_err(CallFailure::managed)?;
            let target = endpoint.clone();
            crate::network_audit::correlate(
                audit,
                crate::network_audit::observe(
                    factory.0.audit.as_ref(),
                    purpose,
                    &endpoint,
                    |meter| async move {
                        let credentials =
                            crate::credentials::Credentials::shared(
                                &provider.name,
                                &provider.endpoint,
                                provider.api_key_env.clone(),
                                provider.api_key.clone(),
                            )?;
                        let key = credentials.get(cancel).await?;
                        let reply = send(
                            PreparedHttpRequest {
                                client: factory
                                    .0
                                    .http_clients
                                    .get(&provider.name)
                                    .expect("Provider连接已冻结"),
                                endpoint: &target,
                                body: Some(body),
                                max_bytes,
                                key: key.as_deref(),
                                timeouts: &provider.timeouts,
                            },
                            &meter,
                            cancel,
                        )
                        .await?;
                        if let Some(validator) = validator {
                            let result = async {
                                HttpValidatorClient::new(
                                    validator.object,
                                    context.clone(),
                                )?
                                .validate(reply.body.clone())
                                .await
                            }
                            .await
                            .map_err(CallFailure::managed)
                            .and_then(|value| value);
                            if let Err(failure) = result {
                                saved.replace(Some(failure));
                                return Err(Error::Protocol(
                                    "HTTP响应投影失败".into(),
                                ));
                            }
                        }
                        Ok(reply)
                    },
                ),
            )
            .await
        }
    };
    if !matches!(
        &result,
        Err(Error::NetworkAuditBeforeSend | Error::NetworkAuditAfterSend)
    ) && let Some(failure) = rejected.borrow_mut().take()
    {
        return Err(failure);
    }
    result.map_err(Error::into_call_failure)
}
struct PreparedHttpRequest<'a> {
    client: &'a reqwest::Client,
    endpoint: &'a str,
    body: Option<serde_json::Value>,
    max_bytes: u32,
    key: Option<&'a str>,
    timeouts: &'a crate::ModelTimeouts,
}

async fn send(
    request: PreparedHttpRequest<'_>,
    meter: &Meter,
    cancel: &CancellationToken,
) -> Result<HttpReply> {
    let PreparedHttpRequest {
        client,
        endpoint,
        body,
        max_bytes,
        key,
        timeouts,
    } = request;
    let head = body.is_none();
    let request = if let Some(body) = body {
        meter.value(Direction::Request, &body).await;
        crate::credentials::http::authorize(
            client.post(endpoint).json(&body),
            key,
        )?
    } else {
        client.head(endpoint)
    };
    // 载荷已在边界冻结，发送及读取始终观察同一取消信号。
    meter.sending(&request);
    let mut response = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        response = crate::model_timeouts::wait(
            timeouts.response_headers_ms,
            crate::ModelTimeoutPhase::ResponseHeaders,
            request.send(),
        ) => response?.map_err(|error| {
            crate::model_timeouts::transport_error(&error, timeouts,
                crate::ModelTimeoutPhase::ResponseHeaders)
        })?,
    };
    let status = response.status().as_u16();
    meter.headers(status);
    if head {
        return Ok(HttpReply {
            status,
            body: Bytes(vec![]),
        });
    }
    if !response.status().is_success() {
        return Err(Error::ModelHttp {
            status,
            code: None,
            message: String::new(),
            retry_after_ms: None,
        });
    }
    let mut bytes = Vec::new();
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            chunk = crate::model_timeouts::wait(
                timeouts.read_idle_ms,
                crate::ModelTimeoutPhase::ResponseBody,
                response.chunk(),
            ) => chunk?.map_err(|error| {
                crate::model_timeouts::transport_error(&error, timeouts,
                    crate::ModelTimeoutPhase::ResponseBody)
            })?,
        };
        let Some(chunk) = chunk else { break };
        meter.chunk(chunk.len());
        if bytes.len().saturating_add(chunk.len()) > max_bytes as usize {
            return Err(Error::HttpBodyLimit {
                limit: u64::from(max_bytes),
            });
        }
        bytes.extend_from_slice(&chunk);
    }
    meter.json(Direction::Response, &bytes).await;
    Ok(HttpReply {
        status,
        body: Bytes(bytes),
    })
}
