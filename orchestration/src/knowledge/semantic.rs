//! 开放语义Provider协议。HTTP只在边缘编码JSON，不借用聊天协议。
pub use super::semantic_protocol::*;
use super::*;
use crate::config::retrieval::SemanticModel;
use composition_compat::{GuestContext, ObjectRef, component_interface};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

/// 已确定用途的语义端点，连接策略仍由同名 Provider 拥有。
struct SemanticEndpoint<'a> {
    provider: &'a str,
    url: &'a str,
    purpose: magumu_model::network_audit::Purpose,
}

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
                context.clone(),
            )?;
        Ok(self.embed_http(input, &context, &control).await)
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
                context.clone(),
            )?;
        Ok(self.rerank_http(input, &context, &control).await)
    }
}
impl SemanticProvider {
    async fn json<T: serde::de::DeserializeOwned + 'static>(
        &self,
        caller: &GuestContext,
        endpoint: SemanticEndpoint<'_>,
        body: serde_json::Value,
        validate: fn(&T) -> Result<()>,
        control: &crate::components::control::CancellationServiceClient,
    ) -> Result<T> {
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.name == endpoint.provider)
            .ok_or_else(|| Error::Configuration("语义Provider不存在".into()))?;
        let origin = magumu_model::edge::origin(&provider.endpoint)
            .ok_or_else(|| Error::Configuration("Provider.endpoint".into()))?;
        if magumu_model::edge::origin(endpoint.url).is_none() {
            return Err(Error::Configuration("语义endpoint".into()));
        }
        if !magumu_model::edge::allowed_endpoint(endpoint.url, &[origin], false)
        {
            return Err(Error::PermissionDenied("语义endpoint origin".into()));
        }
        let request = magumu_model::service::HttpRequest::Json {
            provider: endpoint.provider.into(),
            endpoint: endpoint.url.into(),
            purpose: endpoint.purpose,
            body: crate::model_bridge::dto::data(body)?,
            max_bytes: 2 * 1024 * 1024,
        };
        crate::credentials::http::controlled(control, |cancel| async move {
            let reply = crate::model_bridge::http::request(
                &self.application,
                &self.providers,
                Some(caller),
                request,
                cancel,
                Some(Rc::new(move |bytes| {
                    let response: T =
                        serde_json::from_slice(bytes).map_err(|_| {
                            Error::Protocol("语义HTTP响应格式".into())
                        })?;
                    validate(&response)
                })),
                semantic_http_failure,
            )
            .await?;
            serde_json::from_slice(&reply.body.0)
                .map_err(|_| Error::Protocol("语义HTTP响应格式".into()))
        })
        .await
    }
    async fn embed_http(
        &self,
        input: EmbedRequest,
        caller: &GuestContext,
        control: &crate::components::control::CancellationServiceClient,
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
        let response: Response = self
            .json(
                caller,
                SemanticEndpoint {
                    provider: &input.provider,
                    url: &input.endpoint,
                    purpose: magumu_model::network_audit::Purpose::Embedding,
                },
                serde_json::json!({
                    "model": input.model,
                    "input": input.text,
                    "dimensions": input.dimensions,
                    "encoding_format": "float",
                }),
                |response: &Response| {
                    if response.data.len() != 1 {
                        return Err(Error::Protocol(
                            "embedding必须返回一个向量".into(),
                        ));
                    }
                    if response.data[0].index != 0 {
                        return Err(Error::Protocol("embedding index".into()));
                    }
                    Ok(())
                },
                control,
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
        caller: &GuestContext,
        control: &crate::components::control::CancellationServiceClient,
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
        let response: Response = self
            .json(
                caller,
                SemanticEndpoint {
                    provider: &input.provider,
                    url: &input.endpoint,
                    purpose: magumu_model::network_audit::Purpose::Rerank,
                },
                serde_json::json!({
                    "model": input.model,
                    "query": input.query,
                    "documents": input.documents,
                    "return_documents": false,
                }),
                |_: &Response| Ok(()),
                control,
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
fn semantic_http_failure(error: magumu_model::Failure) -> Error {
    use magumu_model::{Failure, ModelTimeoutPhase};
    match error {
        Failure::ModelTransport {
            phase: ModelTimeoutPhase::ResponseBody,
        } => Error::Protocol("语义HTTP读取失败".into()),
        Failure::ModelTransport { .. } => {
            Error::Protocol("语义HTTP传输失败".into())
        }
        Failure::ModelHttp { status, .. } => {
            Error::Protocol(format!("语义HTTP状态{status}"))
        }
        Failure::HttpBodyLimit { .. } => {
            Error::Protocol("语义HTTP响应超过2MiB".into())
        }
        other => other.into(),
    }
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
