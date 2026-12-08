//! Test fixture: HTTP requests enter the managed Factory.
#![allow(dead_code)]
use composition_compat::{ExportObject, ObjectRef, component_interface};
use magumu_run_controller::*;
use std::rc::Rc;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct HttpModel {
    settings: HttpModelSettings,
    responses: bool,
    application: Option<Application>,
    parameters: serde_json::Value,
    options: serde_json::Value,
    /// 构造时声明的模型能力；None保留未知能力拒绝行为。
    thinking_levels: Option<Vec<thinking::Thinking>>,
    images: bool,
    attachments: Option<AttachmentStore>,
}
impl HttpModel {
    pub fn new(settings: &HttpModelSettings) -> Result<Self> {
        settings.timeouts.validate()?;
        credentials::validate(
            settings.api_key_env.as_deref(),
            settings.api_key.as_ref(),
        )?;
        if !magumu_model::edge::model_endpoint(&settings.endpoint) {
            return Err(Error::Configuration("invalid model URL".into()));
        }
        Ok(Self {
            settings: settings.clone(),
            responses: false,
            application: None,
            parameters: serde_json::json!({}),
            options: serde_json::json!({}),
            thinking_levels: None,
            images: false,
            attachments: None,
        })
    }
    pub fn with_application(mut self, application: Application) -> Self {
        self.application = Some(application);
        self
    }
    /// 显式声明fixture实现的推理等级，与每次请求内容独立。
    pub fn with_thinking_levels(
        mut self,
        levels: Vec<thinking::Thinking>,
    ) -> Self {
        self.thinking_levels = Some(levels);
        self
    }

    pub fn with_image_input(mut self, value: bool) -> Self {
        self.images = value;
        self
    }
    pub fn with_attachment_store(mut self, store: AttachmentStore) -> Self {
        self.attachments = Some(store);
        self
    }
    pub fn with_prompt_cache(mut self, cache: PromptCacheConfig) -> Self {
        self.options = serde_json::json!({"prompt_cache": cache});
        self
    }
    pub fn for_model(
        mut self,
        model: String,
        parameters: serde_json::Value,
    ) -> Self {
        self.settings.model = model;
        self.parameters = parameters;
        self
    }
    async fn run(
        self,
        input: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> Result<()> {
        let owned = self.application.is_none();
        let app = self.application.unwrap_or_default();
        if owned {
            app.start().await.map_err(bridge)?;
        }
        if app
            .provider(&components::adapter::interface(
                components::adapter::OPENAI,
                components::adapter::ADAPTER_PROTOCOL_MAJOR,
            ))
            .await
            .map_err(bridge)?
            .is_none()
        {
            match self.attachments {
                Some(store) => {
                    components::adapter::install_builtin_with_attachments(
                        &app, store,
                    )
                    .await?
                }
                None => components::adapter::install_builtin(&app).await?,
            }
        }
        let adapter = if self.responses {
            components::adapter::RESPONSES
        } else {
            components::adapter::OPENAI
        };
        let key = components::adapter::interface(
            adapter,
            components::adapter::ADAPTER_PROTOCOL_MAJOR,
        );
        let scope = app
            .scope("test.managed.http", vec![key.clone()])
            .await
            .map_err(bridge)?;
        let ended = cancel.child_token();
        let result = async {
            let major = components::adapter::ADAPTER_PROTOCOL_MAJOR;
            let factory = components::adapter::AdapterFactoryClient::new_at(
                scope.require(&key).await.map_err(bridge)?,
                scope.context(),
                components::adapter::contract(adapter, major).interface,
            )
            .map_err(bridge)?;
            let modalities = if self.images {
                vec!["text", "image"]
            } else {
                vec!["text"]
            };
            let value = serde_json::json!({
                "name": self.settings.name, "adapter": adapter,
                "endpoint": self.settings.endpoint,
                "api_key_env": self.settings.api_key_env,
                "api_key": self.settings.api_key,
                "timeouts": self.settings.timeouts,
                "options": self.options,
                "models": [{
                    "name": "fixture", "model": self.settings.model,
                    "context_length": 1048576, "output_reserve": 1,
                    "input_modalities": modalities,
                    "parameters": self.parameters,
                }]
            });
            let mut provider: ProviderConfig = serde_json::from_value(value)?;
            provider.adapter_version = major;
            // 显式声明覆盖能力；其余模型继续使用原有目录继承结果。
            if let Some(levels) = &self.thinking_levels {
                provider.models[0].thinking_levels = Some(levels.clone());
            }
            let service = factory
                .open(components::adapter::OpenRequest {
                    model: provider.models[0].clone(),
                    provider,
                })
                .await
                .map_err(bridge)??;
            let observer = Rc::new(Observer {
                events,
                cancel: ended.clone(),
            })
            .export(&app.executor(), scope.context())
            .map_err(bridge)?;
            components::adapter::ApiModelServiceClient::new(
                service.object,
                scope.context(),
            )
            .map_err(bridge)?
            .generate(input, ObjectRef::new(observer).map_err(bridge)?)
            .await
            .map_err(bridge)?
        }
        .await;
        ended.cancel();
        let cleanup = scope.close().await.map_err(bridge);
        let shutdown = if owned {
            app.shutdown().await.map_err(bridge)
        } else {
            Ok(())
        };
        result.and(cleanup).and(shutdown)
    }
}
fn bridge(error: composition_compat::Error) -> Error {
    Error::Protocol(error.to_string())
}
impl Model for HttpModel {
    fn generate(
        &self,
        input: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        let model = self.clone();
        Box::pin(async move {
            tokio::task::LocalSet::new()
                .run_until(model.run(input, events, cancel))
                .await
        })
    }
}
pub struct ResponsesModel(HttpModel);
impl ResponsesModel {
    pub fn new(settings: &HttpModelSettings) -> Result<Self> {
        let mut inner = HttpModel::new(settings)?;
        inner.responses = true;
        Ok(Self(inner))
    }
    pub fn configured(
        mut self,
        model: String,
        parameters: serde_json::Value,
        cache: PromptCacheConfig,
    ) -> Self {
        self.0 = self.0.for_model(model, parameters).with_prompt_cache(cache);
        self
    }
}
impl Model for ResponsesModel {
    fn generate(
        &self,
        input: ModelRequest,
        events: mpsc::Sender<ModelEvent>,
        cancel: CancellationToken,
    ) -> LocalFuture<Result<()>> {
        self.0.generate(input, events, cancel)
    }
}
struct Observer {
    events: mpsc::Sender<ModelEvent>,
    cancel: CancellationToken,
}
#[component_interface(
    namespace = "agent",
    name = "model_observer",
    version = 4
)]
impl Observer {
    pub async fn push(
        &self,
        event: ModelEvent,
    ) -> composition_compat::Result<Result<()>> {
        Ok(self.events.send(event).await.map_err(|_| Error::Cancelled))
    }
    pub async fn admit_retry(&self) -> composition_compat::Result<Result<()>> {
        Ok(Ok(()))
    }
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        self.cancel.cancelled().await;
        Ok(())
    }
}
