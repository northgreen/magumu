//! 内置HTTP协议能力及严格选项Schema。
use crate::{Error, ProviderSettings, Result};
/// 内置 OpenAI Chat Completions Adapter 的稳定协议标识。
pub const OPENAI: &str = "openai-chat-completions";
/// 内置 OpenAI Responses Adapter 的稳定协议标识。
pub const RESPONSES: &str = "openai-responses";
/// Adapter 自描述值，宿主据此拒绝未知 options/parameters
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    /// 受支持输入、工具、计数与认证能力
    pub capabilities: Capabilities,
    /// 严格 Provider.options 对象 Schema
    pub options: serde_json::Value,
    /// 严格 Model.parameters 对象 Schema
    pub parameters: serde_json::Value,
}
/// Adapter 可观察能力；能力声明不替代宿主权限和预算
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capabilities {
    /// Adapter 可映射的推理等级；仍须与模型元数据取交集。
    #[serde(default)]
    pub thinking: Vec<super::ThinkingMetadata>,
    /// 支持的输入类型，当前必须包含 text
    pub input: Vec<String>,
    /// 是否支持工具调用
    pub tools: bool,
    /// token 计数的准确性声明
    pub token_count: TokenCounting,
    /// 支持的认证方案标签，如 bearer
    pub authentication: Vec<String>,
}
/// Adapter token 计数策略，不是供应商实际 usage
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenCounting {
    /// 无精确 tokenizer 时使用保守估算
    Conservative,
    /// 使用与目标模型一致的精确计数
    Exact,
}
/// 返回内置 Chat Completions 能力和严格参数 Schema
pub fn openai_descriptor() -> Descriptor {
    Descriptor {
        capabilities: Capabilities {
            thinking: vec![
                super::ThinkingMetadata::Off,
                super::ThinkingMetadata::Minimal,
                super::ThinkingMetadata::Low,
                super::ThinkingMetadata::Medium,
                super::ThinkingMetadata::High,
            ],
            input: vec!["text".into(), "image".into()],
            tools: true,
            token_count: TokenCounting::Conservative,
            authentication: vec!["bearer".into()],
        },
        options: options_schema(false),
        parameters: openai_parameters_schema(),
    }
}
/// Responses 独立生成参数；连接策略沿用 Provider 所有权
pub fn responses_descriptor() -> Descriptor {
    let mut descriptor = openai_descriptor();
    descriptor.options = options_schema(true);
    descriptor.parameters = serde_json::json!({
        "description": "Responses独立生成参数；不允许覆盖连接或历史。",
        "type": "object",
        "properties": {
            "temperature": {"type": "number", "description": "采样温度。"},
            "top_p": {"type": "number", "description": "核采样概率。"},
            "reasoning": {
                "description": "供应商推理参数；能力由模型声明。",
                "type": "object",
                "properties": {
                    "effort": {"type": "string", "description": "推理强度。"},
                    "summary": {"type": "string", "description": "推理摘要策略。"}
                },
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    });
    descriptor
}
/// 连接与认证由 Provider 字段承载，内置 Adapter 不接受额外连接选项。
pub fn options_schema(responses: bool) -> serde_json::Value {
    let mut cache = serde_json::to_value(
        schemars::generate::SchemaSettings::draft07()
            .into_generator()
            .into_root_schema_for::<crate::PromptCacheConfig>(),
    )
    .expect("Schema is JSON data");
    let definitions = cache
        .as_object_mut()
        .unwrap()
        .remove("definitions")
        .unwrap_or_else(|| serde_json::json!({}));
    cache.as_object_mut().unwrap().remove("$schema");
    if !responses {
        // 协议专属选项在目录Schema层即拒绝，和open时的语义校验一致。
        cache["properties"]
            .as_object_mut()
            .unwrap()
            .remove("responses");
        cache["allOf"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({
                "properties": {"capability": {
                    "enum": ["none", "key", "retention_24h"]
                }}
            }));
    }
    serde_json::json!({
        "description":"OpenAI协议连接选项；地址、凭据和超时由Provider公共字段控制。",
        "type": "object",
        "definitions":definitions,
        "properties": {
            "prompt_cache": cache
        },
        "additionalProperties": false,
    })
}
/// 仅声明可以透传的生成参数，模型名、消息和输出限制由宿主管理。
pub fn openai_parameters_schema() -> serde_json::Value {
    serde_json::json!({
        "description":"模型生成参数，随下一请求生效；具体数值可用范围仍受所选供应商和模型约束。",
        "type": "object",
        "properties": {
            "temperature": { "type": "number",
                "description":"采样温度；省略时使用服务端默认值。" },
            "top_p": { "type": "number", "description":"核采样概率；省略时使用服务端默认值。" },
            "frequency_penalty": { "type": "number",
                "description":"按词频施加的重复惩罚；省略时不额外指定。" },
            "presence_penalty": { "type": "number",
                "description":"按已出现词施加的重复惩罚；省略时不额外指定。" },
            "seed": { "type": "integer",
                "description":"供应商支持时使用的采样种子，不保证跨模型确定性。" },
            "stop": {
                "description":"遇到任一停止字符串时结束生成；省略时使用模型默认策略。",
                "type": "array",
                "items": { "type": "string", "description":"停止字符串，按供应商原协议传递。" },
            },
        },
        "additionalProperties": false,
    })
}
/// 在连接创建前校验协议选项、缓存组合及生成参数。
pub fn validate(
    descriptor: &Descriptor,
    provider: &ProviderSettings,
) -> Result<()> {
    descriptor.validate()?;
    // 内置HTTP协议在离线装配时采用与真实连接相同的地址边界。
    if matches!(provider.adapter.as_str(), OPENAI | RESPONSES)
        && !crate::edge::model_endpoint(&provider.endpoint)
    {
        return Err(Error::Configuration("invalid model URL".into()));
    }
    validate_value("model.options", &descriptor.options, &provider.options)?;
    crate::PromptCacheConfig::from_options(&provider.options)?
        .validate_responses(provider.adapter == RESPONSES)?;
    for model in &provider.models {
        validate_value(
            "model.parameters",
            &descriptor.parameters,
            &model.parameters,
        )?;
    }
    Ok(())
}
pub(crate) fn validate_value(
    id: &str,
    schema: &serde_json::Value,
    value: &serde_json::Value,
) -> Result<()> {
    composition_config::Definition::new(id, schema.clone())
        .and_then(|definition| definition.compile())
        .and_then(|definition| definition.validate(value))
        .map_err(|_| {
            Error::Configuration("模型选项或参数Schema校验失败".into())
        })
}

impl Descriptor {
    /// 能力、认证标签及Schema在任何打开连接前完成校验。
    pub fn validate(&self) -> Result<()> {
        if !self.capabilities.input.iter().any(|kind| kind == "text")
            || self.capabilities.authentication.iter().any(|scheme| {
                scheme.is_empty()
                    || scheme.len() > 64
                    || scheme.chars().any(char::is_control)
            })
        {
            return Err(Error::Configuration("Adapter能力描述无效".into()));
        }
        for schema in [&self.options, &self.parameters] {
            if schema["type"] != "object"
                || schema["additionalProperties"] != false
            {
                return Err(Error::Configuration(
                    "Adapter选项与参数Schema须为严格object".into(),
                ));
            }
            composition_config::Definition::new(
                "model.descriptor",
                schema.clone(),
            )
            .and_then(|definition| definition.compile())
            .map_err(|_| {
                Error::Configuration("Adapter Schema声明无效".into())
            })?;
        }
        Ok(())
    }
}
