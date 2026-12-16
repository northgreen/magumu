//! Provider连接池与并发槽按实例共享，模型只冻结远端身份与参数。
use super::*;
use crate::projection::{PreparedInput, Transport};
use crate::settings::descriptor;
use crate::transport::batch_counter::{self, Encoder};
use crate::transport::{HttpModel, ResponsesModel};
use std::sync::{Arc, Mutex};
use tokio::sync::Semaphore;

#[derive(Clone)]
pub(super) enum Protocol {
    Chat(HttpModel),
    Responses(ResponsesModel),
}
impl Protocol {
    pub(super) fn encoder(&self) -> Encoder<'_> {
        match self {
            Self::Chat(model) => Encoder::Chat(model),
            Self::Responses(model) => Encoder::Responses(model),
        }
    }
    pub(super) fn transport(&self) -> &dyn Transport {
        match self {
            Self::Chat(model) => model,
            Self::Responses(model) => model,
        }
    }
    pub(super) fn with_payloads(
        &self,
        bytes: crate::attachments::Payloads,
    ) -> Self {
        match self {
            Self::Chat(model) => Self::Chat(model.clone().with_payloads(bytes)),
            Self::Responses(model) => Self::Responses(ResponsesModel(
                model.0.clone().with_payloads(bytes),
            )),
        }
    }
}
pub(super) struct Entry {
    pub model: crate::ModelSettings,
    pub descriptor: descriptor::Descriptor,
    pub retry: crate::retry::CompiledPolicy,
    pub failover: bool,
    pub quota: Rc<Semaphore>,
    pub protocol: Protocol,
    pub calibration: Arc<Mutex<super::calibration::Calibration>>,
}
impl Entry {
    /// 复核当前共享计数与服务端上限；等待并发槽后仍须重新读取。
    pub(super) fn validate_input_limit(
        &self,
        input: &crate::calculation::Snapshot,
    ) -> Result<()> {
        let calibration = self.calibration.lock().expect("模型校准锁");
        if let Some(limit) = calibration.input_limit() {
            let actual = calibration.estimate(input);
            if actual > limit {
                return Err(crate::input_feedback::InputTokenFeedback {
                    actual,
                    limit,
                }
                .into_error());
            }
        }
        Ok(())
    }

    pub(super) fn input(
        &self,
        request: &magumu_agent::model::Request,
    ) -> Result<PreparedInput> {
        validate_request(&self.model, request)?;
        let input = PreparedInput::from_core(request)?;
        Ok(input)
    }
    pub(super) fn estimate(
        &self,
        request: &magumu_agent::model::Request,
    ) -> Result<u64> {
        let input = self.input(request)?;
        let count = self.count(&input)?;
        Ok(self.estimate_count(&count))
    }
    pub(super) fn estimate_count(
        &self,
        count: &crate::calculation::Snapshot,
    ) -> u64 {
        self.calibration.lock().expect("模型校准锁").estimate(count) as u64
    }
    pub(super) fn count(
        &self,
        input: &PreparedInput,
    ) -> Result<crate::transport::token_estimate::Input> {
        batch_counter::count(
            self.protocol.encoder(),
            &input.messages,
            &input.tools,
            true,
        )
    }
}
pub(super) fn prepare(
    providers: &[ProviderSettings],
    audit: Option<crate::network_audit::Client>,
    quotas: &BTreeMap<String, Rc<Semaphore>>,
    calibration: &super::CalibrationStore,
) -> Result<BTreeMap<String, Rc<Entry>>> {
    let mut entries = BTreeMap::new();
    for provider in providers {
        let descriptor = match provider.adapter.as_str() {
            descriptor::OPENAI => descriptor::openai_descriptor(),
            descriptor::RESPONSES => descriptor::responses_descriptor(),
            _ => {
                return Err(Error::Configuration(
                    "此工厂仅提供内置HTTP协议；第三方沿独立工厂绑定".into(),
                ));
            }
        };
        descriptor::validate(&descriptor, provider)?;
        let settings = crate::HttpModelSettings {
            name: provider.name.clone(),
            endpoint: provider.endpoint.clone(),
            model: String::new(),
            api_key_env: provider.api_key_env.clone(),
            api_key: provider.api_key.clone(),
            timeouts: provider.timeouts.clone(),
        };
        let base = if provider.adapter == descriptor::RESPONSES {
            ResponsesModel::new(&settings)?.0
        } else {
            HttpModel::new(&settings)?
        };
        let base = match &audit {
            Some(audit) => base.with_network_audit(audit.clone()),
            None => base,
        };
        let quota = quotas.get(&provider.name).expect("已校验Provider配额");
        let cache = crate::PromptCacheConfig::from_options(&provider.options)?;
        for model in &provider.models {
            let images = model.input_modalities.as_ref().is_some_and(|input| {
                input.iter().any(|modality| modality == "image")
            });
            let http = base.clone().with_image_input(images);
            let protocol = if provider.adapter == descriptor::RESPONSES {
                Protocol::Responses(ResponsesModel(http).configured(
                    model.model.clone(),
                    model.parameters.clone(),
                    cache.clone(),
                ))
            } else {
                Protocol::Chat(
                    http.for_model(
                        model.model.clone(),
                        model.parameters.clone(),
                    )
                    .with_prompt_cache(cache.clone()),
                )
            };
            entries.insert(
                provider.model_id(model),
                Rc::new(Entry {
                    model: model.clone(),
                    descriptor: descriptor.clone(),
                    retry: crate::retry::CompiledPolicy::new(&provider.retry)?,
                    failover: providers
                        .iter()
                        .any(|provider| !provider.retry.failover.is_empty()),
                    quota: quota.clone(),
                    protocol,
                    calibration: calibration.model(&provider.model_id(model)),
                }),
            );
        }
    }
    Ok(entries)
}

/// 冻结请求只校验最终上限和能力，不再填入默认值或改动消息。
pub(super) fn validate_request(
    model: &crate::ModelSettings,
    request: &magumu_agent::model::Request,
) -> Result<()> {
    let thinking =
        crate::settings::ThinkingMetadata::from_core(&request.thinking)?;
    if model.tools == Some(false) && !request.tools.is_empty() {
        return Err(Error::InvalidArguments(
            "模型元数据明确拒绝工具调用".into(),
        ));
    }
    if let Some(thinking) = &thinking
        && model
            .thinking_levels
            .as_ref()
            .is_none_or(|levels| !levels.contains(thinking))
    {
        return Err(Error::ThinkingUnsupported {
            model: model.model.clone(),
            level: thinking.clone(),
        });
    }
    if request.output_limit.is_some_and(|limit| {
        limit == 0
            || limit > model.context_length as u64
            || model
                .max_output_tokens
                .is_some_and(|cap| limit > cap as u64)
            || model.output_limit.is_some_and(|cap| limit > cap as u64)
    }) {
        return Err(Error::InvalidArguments("生成输出超过模型限制".into()));
    }
    Ok(())
}
