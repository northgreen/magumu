//! 开放语义Provider协议。HTTP只在边缘编码JSON，不借用聊天协议。
pub use super::semantic_protocol::*;
use super::*;
use crate::config::retrieval::SemanticModel;
use composition_compat::{GuestContext, ObjectRef, component_interface};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

/// 内置语义 HTTP 服务，显式开放协议，不隐式借用聊天请求格式
#[derive(composition_host::Component)]
pub struct SemanticProvider {
    /// 复用宿主组合根与网络审计owner。
    #[input]
    pub application: Application,
    /// 仅从这些 Provider 取得连接、凭据引用和 origin 边界
    #[input]
    pub providers: Vec<ProviderConfig>,
}
#[component_interface(namespace = "knowledge", name = "semantic", version = 1)]
impl SemanticProvider {
    /// 生成指定身份的向量；control 取消停止真实 HTTP，错误保留内层业务类型
    pub async fn embed(
        &self,
        context: GuestContext,
        input: EmbedRequest,
        control: ObjectRef<crate::components::control::CancellationService>,
    ) -> composition_compat::Result<Result<EmbedReply>> {
        let control =
            crate::components::control::CancellationServiceClient::new(
                control.object,
                context,
            )?;
        let audit = crate::network_audit::Client::new(self.application.clone());
        let endpoint = input.endpoint.clone();
        Ok(audit
            .observe(
                crate::network_audit::Purpose::Embedding,
                &endpoint,
                |meter| async move {
                    crate::credentials::http::controlled(
                        &control,
                        |cancel| async move {
                            self.embed_http(input, &meter, &cancel).await
                        },
                    )
                    .await
                },
            )
            .await)
    }
    /// 重排已授权候选；仅返回位置顺序，control 取消停止真实 HTTP
    pub async fn rerank(
        &self,
        context: GuestContext,
        input: RerankRequest,
        control: ObjectRef<crate::components::control::CancellationService>,
    ) -> composition_compat::Result<Result<RerankReply>> {
        let control =
            crate::components::control::CancellationServiceClient::new(
                control.object,
                context,
            )?;
        let audit = crate::network_audit::Client::new(self.application.clone());
        let endpoint = input.endpoint.clone();
        Ok(audit
            .observe(
                crate::network_audit::Purpose::Rerank,
                &endpoint,
                |meter| async move {
                    crate::credentials::http::controlled(
                        &control,
                        |cancel| async move {
                            self.rerank_http(input, &meter, &cancel).await
                        },
                    )
                    .await
                },
            )
            .await)
    }
}
impl SemanticProvider {
    async fn connection(
        &self,
        name: &str,
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<reqwest::RequestBuilder> {
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.name == name)
            .ok_or_else(|| Error::Configuration("语义Provider不存在".into()))?;
        let url = reqwest::Url::parse(endpoint)
            .map_err(|_| Error::Configuration("语义endpoint".into()))?;
        let origin = reqwest::Url::parse(&provider.endpoint)
            .map_err(|_| Error::Configuration("Provider.endpoint".into()))?
            .origin();
        if url.origin() != origin
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(Error::PermissionDenied("语义endpoint origin".into()));
        }
        // 禁止重定向，避免Authorization传播到未获授主机；不记录密钥或响应正文。
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| Error::Protocol("语义HTTP客户端".into()))?;
        let credentials = crate::credentials::Credentials::shared(
            &provider.name,
            &provider.endpoint,
            provider.api_key_env.clone(),
            provider.api_key.clone(),
        )?;
        let key = credentials.get(cancel).await?;
        crate::credentials::http::authorize(
            client.post(endpoint),
            key.as_deref(),
        )
    }
    async fn embed_http(
        &self,
        input: EmbedRequest,
        meter: &crate::network_audit::Meter,
        cancel: &CancellationToken,
    ) -> Result<EmbedReply> {
        #[derive(Deserialize)]
        struct Item {
            index: u32,
            embedding: Vec<f64>,
        }
        #[derive(Deserialize)]
        struct Usage {
            prompt_tokens: u64,
        }
        #[derive(Deserialize)]
        struct Response {
            model: String,
            data: Vec<Item>,
            usage: Usage,
        }
        let request = self
            .connection(&input.provider, &input.endpoint, cancel)
            .await?
            .json(&serde_json::json!({
                "model": input.model,
                "input": input.text,
                "dimensions": input.dimensions,
                "encoding_format": "float",
            }));
        let response: Response = crate::credentials::http::cancelled(
            cancel,
            bounded_response(request, meter),
        )
        .await?;
        let [item]: [Item; 1] = response
            .data
            .try_into()
            .map_err(|_| Error::Protocol("embedding必须返回一个向量".into()))?;
        if item.index != 0 {
            return Err(Error::Protocol("embedding index".into()));
        }
        Ok(EmbedReply {
            model: response.model,
            generation: input.generation,
            vector: item.embedding,
            input_tokens: response.usage.prompt_tokens,
        })
    }
    async fn rerank_http(
        &self,
        input: RerankRequest,
        meter: &crate::network_audit::Meter,
        cancel: &CancellationToken,
    ) -> Result<RerankReply> {
        #[derive(Deserialize)]
        struct Item {
            index: u32,
        }
        #[derive(Deserialize)]
        struct Usage {
            total_tokens: u64,
        }
        #[derive(Deserialize)]
        struct Response {
            results: Vec<Item>,
            usage: Usage,
        }
        // 明确的rerank端点，不向Chat Completions伪装排序请求。
        let request = self
            .connection(&input.provider, &input.endpoint, cancel)
            .await?
            .json(&serde_json::json!({
                "model": input.model,
                "query": input.query,
                "documents": input.documents,
                "return_documents": false,
            }));
        let response: Response = crate::credentials::http::cancelled(
            cancel,
            bounded_response(request, meter),
        )
        .await?;
        Ok(RerankReply {
            model: input.model,
            generation: input.generation,
            order: response
                .results
                .into_iter()
                .map(|item| item.index)
                .collect(),
            input_tokens: response.usage.total_tokens,
        })
    }
}
async fn bounded_response<T: serde::de::DeserializeOwned>(
    request: reqwest::RequestBuilder,
    meter: &crate::network_audit::Meter,
) -> Result<T> {
    if meter.capturing()
        && let Some(request) = request.try_clone().and_then(|r| r.build().ok())
        && let Some(bytes) = request.body().and_then(|body| body.as_bytes())
    {
        meter
            .json(crate::network_audit::Direction::Request, bytes)
            .await;
    }
    meter.sending(&request);
    let mut response = request
        .send()
        .await
        .map_err(|_| Error::Protocol("语义HTTP传输失败".into()))?;
    meter.headers(response.status().as_u16());
    if !response.status().is_success() {
        return Err(Error::Protocol(format!(
            "语义HTTP状态{}",
            response.status().as_u16()
        )));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| Error::Protocol("语义HTTP读取失败".into()))?
    {
        meter.chunk(chunk.len());
        if bytes.len().saturating_add(chunk.len()) > 2 * 1024 * 1024 {
            return Err(Error::Protocol("语义HTTP响应超过2MiB".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    meter
        .json(crate::network_audit::Direction::Response, &bytes)
        .await;
    serde_json::from_slice(&bytes)
        .map_err(|_| Error::Protocol("语义HTTP响应格式".into()))
}

#[derive(Clone)]
pub(super) struct SemanticRuntime {
    pub application: Application,
    pub config: crate::config::retrieval::RetrievalConfig,
}
impl SemanticRuntime {
    #[cfg(test)]
    pub async fn embed(
        &self,
        store: &knowledge::KnowledgeStore,
        config: &SemanticModel,
        text: String,
        cancel: CancellationToken,
    ) -> Result<EmbedReply> {
        self.embed_checked(store, config, text, cancel, || Ok(()))
            .await
    }
    pub async fn embed_checked(
        &self,
        store: &knowledge::KnowledgeStore,
        config: &SemanticModel,
        text: String,
        cancel: CancellationToken,
        check: impl Fn() -> Result<()>,
    ) -> Result<EmbedReply> {
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(config.timeout_ms);
        reserve(store, config, text.len())?;
        let application = self.application.clone();
        let scope =
            guarded(deadline, config.timeout_ms, cancel.clone(), async {
                application
                    .scope("knowledge.embed", vec![config.interface.clone()])
                    .await
                    .map_err(component_error)
            })
            .await?;
        let (control, guard) = crate::components::control::export(
            &application.executor(),
            scope.context(),
            &cancel,
        )?;
        let work = async {
            let object = scope
                .require(&config.interface)
                .await
                .map_err(component_error)?;
            let identity = object.contract().interface.clone();
            let client = SemanticProviderClient::new_at(
                object,
                scope.context(),
                identity,
            )
            .map_err(component_error)?;
            check()?;
            let reply = client
                .embed(
                    EmbedRequest {
                        provider: config.provider.clone(),
                        endpoint: config.endpoint.clone(),
                        model: config.model.clone(),
                        dimensions: config.dimensions,
                        generation: config.generation,
                        text,
                    },
                    ObjectRef::new(control).map_err(component_error)?,
                )
                .await
                .map_err(component_error)??;
            if reply.model != config.model
                || reply.generation != config.generation
                || reply.vector.len() != config.dimensions as usize
                || reply
                    .vector
                    .iter()
                    .any(|x| !x.is_finite() || x.abs() > f64::from(f32::MAX))
                || reply.vector.iter().all(|x| *x == 0.0)
                || reply.input_tokens > u64::from(config.max_input_bytes)
            {
                return Err(Error::Protocol(
                    "embedding模型/代次/维度/usage无效".into(),
                ));
            }
            store
                .record_semantic_usage(&config.model, reply.input_tokens)
                .map_err(bridge)?;
            Ok(reply)
        };
        let budget_key = model_budget_key(config);
        let work = crate::components::model::with_provider_budget(
            &self.application,
            &config.provider,
            &budget_key,
            cancel.clone(),
            work,
        );
        let result = guarded(deadline, config.timeout_ms, cancel, work).await;
        guard.0.cancel();
        let cleanup = scope.close().await.map_err(component_error);
        result.and_then(|value| cleanup.map(|_| value))
    }
    pub async fn rerank_checked(
        &self,
        store: &knowledge::KnowledgeStore,
        config: &SemanticModel,
        query: String,
        documents: Vec<String>,
        cancel: CancellationToken,
        check: impl Fn() -> Result<()>,
    ) -> Result<RerankReply> {
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(config.timeout_ms);
        let bytes = documents
            .iter()
            .try_fold(query.len(), |sum, text| sum.checked_add(text.len()))
            .ok_or(Error::Knowledge(knowledge::Error::Budget))?;
        reserve(store, config, bytes)?;
        let count = documents.len();
        let scope =
            guarded(deadline, config.timeout_ms, cancel.clone(), async {
                self.application
                    .scope("knowledge.rerank", vec![config.interface.clone()])
                    .await
                    .map_err(component_error)
            })
            .await?;
        let (control, guard) = crate::components::control::export(
            &self.application.executor(),
            scope.context(),
            &cancel,
        )?;
        let work = async {
            let object = scope
                .require(&config.interface)
                .await
                .map_err(component_error)?;
            let identity = object.contract().interface.clone();
            let client = SemanticProviderClient::new_at(
                object,
                scope.context(),
                identity,
            )
            .map_err(component_error)?;
            check()?;
            let reply = client
                .rerank(
                    RerankRequest {
                        provider: config.provider.clone(),
                        endpoint: config.endpoint.clone(),
                        model: config.model.clone(),
                        generation: config.generation,
                        query,
                        documents,
                    },
                    ObjectRef::new(control).map_err(component_error)?,
                )
                .await
                .map_err(component_error)??;
            let unique: BTreeSet<_> = reply.order.iter().copied().collect();
            if reply.model != config.model
                || reply.generation != config.generation
                || unique.len() != count
                || reply.order.len() != count
                || unique.iter().any(|index| *index as usize >= count)
                || reply.input_tokens > u64::from(config.max_input_bytes)
            {
                return Err(Error::Protocol(
                    "rerank模型/代次/排列/usage无效".into(),
                ));
            }
            store
                .record_semantic_usage(&config.model, reply.input_tokens)
                .map_err(bridge)?;
            Ok(reply)
        };
        let budget_key = model_budget_key(config);
        let work = crate::components::model::with_provider_budget(
            &self.application,
            &config.provider,
            &budget_key,
            cancel.clone(),
            work,
        );
        let result = guarded(deadline, config.timeout_ms, cancel, work).await;
        guard.0.cancel();
        let cleanup = scope.close().await.map_err(component_error);
        result.and_then(|value| cleanup.map(|_| value))
    }
}
fn model_budget_key(model: &SemanticModel) -> String {
    // 固定长度身份避免远端模型长名称超过宿主配额键预算，同模型跨会话共用槽。
    let name = format!("{}/{}", model.provider, model.model);
    format!("semantic:{:x}", Sha256::digest(name.as_bytes()))
}
fn reserve(
    store: &knowledge::KnowledgeStore,
    model: &SemanticModel,
    bytes: usize,
) -> Result<()> {
    if bytes == 0 || bytes > model.max_input_bytes as usize {
        return Err(Error::Knowledge(knowledge::Error::Budget));
    }
    // UTF-8字节数作为保守token上界；未知usage/取消不退款，跨进程不超卖。
    let config = knowledge::MaintenanceConfig {
        enabled: true,
        model: model.model.clone(),
        max_request_tokens: u64::from(model.max_input_bytes),
        window_ms: model.window_ms,
        window_tokens: model.window_tokens,
        window_money_micros: Some(model.window_money_micros),
        price_per_million_micros: Some(model.price_per_million_micros),
        ..Default::default()
    };
    store
        .reserve_budget(&config, crate::now_ms())
        .map_err(bridge)?;
    Ok(())
}
async fn guarded<T>(
    deadline: tokio::time::Instant,
    ms: u64,
    cancel: CancellationToken,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout_at(deadline, work) =>
            result.map_err(|_| Error::Knowledge(knowledge::Error::Timeout {
                operation: "semantic".into(), millis: ms,
            }))?,
    }
}
fn component_error(error: impl std::fmt::Display) -> Error {
    Error::Protocol(format!("语义组件：{error}"))
}
