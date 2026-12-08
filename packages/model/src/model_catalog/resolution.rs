//! 原始声明保留 missing/null；解析完成才构造生产 ModelSettings。
use super::{CatalogReference, Metadata, ModelCatalog, split_reference};
use crate::{Error, ModelSettings, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// 磁盘覆盖的三态；Missing继承，Null清空，Value显式覆盖。
#[derive(Clone, Debug, Default, PartialEq)]
pub enum FieldOverride<T> {
    /// 配置中未出现此字段。
    #[default]
    Missing,
    /// 配置显式声明 null。
    Null,
    /// 配置显式声明值。
    Value(T),
}
impl<T> FieldOverride<T> {
    fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }
}
impl<T: Serialize> Serialize for FieldOverride<T> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Missing | Self::Null => serializer.serialize_none(),
            Self::Value(value) => value.serialize(serializer),
        }
    }
}
impl<'de, T: Deserialize<'de>> Deserialize<'de> for FieldOverride<T> {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Ok(match Option::<T>::deserialize(deserializer)? {
            None => Self::Null,
            Some(value) => Self::Value(value),
        })
    }
}
fn present<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// 磁盘声明形状；能力覆盖通过 JSON 保留缺省和显式 null 的区别。
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(transform = declaration_shape)]
pub struct RawModelDeclaration {
    /// 显式模型层覆盖文件；省略或 null 使用自动选择。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1))]
    pub prompt_file: Option<std::path::PathBuf>,
    /// 可省略；默认使用model原始ID。null、空值和控制字符非法。
    /// 组合身份生成的core接口最多256字节，过长时须设置更短别名。
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "super::name_schema")]
    pub name: Option<String>,
    /// 发往当前 Provider 的远端 ID，继承始终保持此值。
    #[schemars(schema_with = "super::remote_schema")]
    pub model: String,
    /// 一跳目录引用 provider/model；只按第一个斜杠拆分。
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(schema_with = "super::reference_schema")]
    #[schemars(extend("examples" = ["openai/gpt-4.1", "origin/org/model-id"]))]
    pub metadata_from: Option<String>,
    /// 总上下文容量；省略时继承，解析后必须存在。
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    #[schemars(with = "usize", range(min = 1026))]
    pub context_length: Option<usize>,
    /// 最大输出能力；省略继承，null 明确清空。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<usize>", range(min = 1))]
    pub max_output_tokens: FieldOverride<usize>,
    /// 请求上限；null 使用解析后的最大输出能力。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<usize>", range(min = 1))]
    pub output_limit: FieldOverride<usize>,
    /// 输入预算预留；null 使用解析后的能力或4096。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<usize>", range(min = 1))]
    pub output_reserve: FieldOverride<usize>,
    /// 输入模态；省略继承，null 清空。请求仍受 Adapter 能力限制。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<Vec<String>>")]
    pub input_modalities: FieldOverride<Vec<String>>,
    /// 工具调用能力；省略继承，null 清空。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<bool>")]
    pub tools: FieldOverride<bool>,
    /// 推理能力；省略继承，null 清空。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<bool>")]
    pub reasoning: FieldOverride<bool>,
    /// 已确认的推理等级；省略继承，null 清空。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<Vec<crate::settings::ThinkingMetadata>>")]
    pub thinking_levels: FieldOverride<Vec<crate::settings::ThinkingMetadata>>,
    /// 缓存能力；省略继承，null 清空。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<bool>")]
    pub cache: FieldOverride<bool>,
    /// USD/百万 token 报价；省略继承，null 清空。
    #[serde(default, skip_serializing_if = "FieldOverride::is_missing")]
    #[schemars(with = "Option<super::Price>")]
    pub price: FieldOverride<super::Price>,
    /// 仅当前 Adapter 的参数，目录绝不继承采样或兼容选项。
    #[serde(default = "parameters")]
    #[schemars(with = "BTreeMap<String, Value>")]
    pub parameters: Value,
}
fn parameters() -> Value {
    serde_json::json!({})
}
fn declaration_shape(schema: &mut schemars::Schema) {
    schema.insert(
        "anyOf".into(),
        serde_json::json!([
            {"required": ["context_length"]},
            {"required": ["metadata_from"]}
        ]),
    );
}
/// 每字段来源及能力随有效配置冻结；不含连接与凭据。
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ResolvedMetadata {
    /// 元数据快照。
    pub metadata: Metadata,
    /// 字段到配置或目录来源的映射。
    pub sources: BTreeMap<String, String>,
}
/// 所有入口共用的纯解析边界，Reader 与 Config 使用同一路径。
pub fn resolve_document(
    document: &mut Value,
) -> Result<BTreeMap<String, ResolvedMetadata>> {
    let references: Vec<CatalogReference> = serde_json::from_value(
        document
            .get("catalogs")
            .cloned()
            .unwrap_or(serde_json::json!([])),
    )?;
    let mut index = BTreeMap::new();
    let mut names = std::collections::BTreeSet::new();
    for reference in references {
        if !super::valid_model_name(&reference.name)
            || !names.insert(reference.name)
        {
            return Err(Error::Configuration("catalogs 来源名称重复".into()));
        }
        for entry in ModelCatalog::load(&reference.path)?.entries {
            let key = format!("{}/{}", entry.provider, entry.model);
            if index.insert(key.clone(), entry).is_some() {
                return Err(Error::Configuration(format!(
                    "catalogs: 来源身份冲突 {key}",
                )));
            }
        }
    }
    let mut resolved = BTreeMap::new();
    let Some(providers) =
        document.get_mut("providers").and_then(Value::as_array_mut)
    else {
        return Ok(resolved);
    };
    for (pi, provider) in providers.iter_mut().enumerate() {
        let provider_name = provider["name"].as_str().unwrap_or("").to_owned();
        let Some(models) =
            provider.get_mut("models").and_then(Value::as_array_mut)
        else {
            continue;
        };
        for (mi, model) in models.iter_mut().enumerate() {
            let path = format!("/providers/{pi}/models/{mi}");
            let metadata = resolve_model(model, &index, &path)?;
            let key = format!(
                "{}/{}",
                provider_name,
                model["name"].as_str().unwrap_or("")
            );
            resolved.insert(key, metadata);
        }
    }
    Ok(resolved)
}
fn resolve_model(
    value: &mut Value,
    index: &BTreeMap<String, super::Entry>,
    path: &str,
) -> Result<ResolvedMetadata> {
    let fail =
        |message: String| Error::Configuration(format!("{path}: {message}"));
    // 类型检查先于合并；拒绝未知字段，null name/context/reference 明确非法。
    for field in ["name", "model", "context_length", "metadata_from"] {
        if value.get(field) == Some(&Value::Null) {
            return Err(fail(format!("{field} 不能为 null")));
        }
    }
    let _: RawModelDeclaration = serde_json::from_value(value.clone())
        .map_err(|e| fail(e.to_string()))?;
    let reference = value.get("metadata_from").and_then(Value::as_str);
    let mut result = ResolvedMetadata::default();
    if let Some(reference) = reference {
        split_reference(reference)
            .map_err(|error| fail(format!("metadata_from: {error}")))?;
        let entry = index
            .get(reference)
            .ok_or_else(|| fail(format!("metadata_from 未找到 {reference}")))?;
        result.metadata = entry.metadata.clone();
        for key in serde_json::to_value(&result.metadata)?
            .as_object()
            .expect("metadata object")
            .keys()
        {
            result.sources.insert(
                key.clone(),
                entry
                    .field_sources
                    .get(key)
                    .unwrap_or(&entry.source)
                    .clone(),
            );
        }
        result.sources.extend(entry.field_sources.clone());
    }
    let mut metadata = serde_json::to_value(&result.metadata)?;
    if metadata.get("thinking_levels").is_none() {
        metadata["thinking_levels"] = Value::Null;
    }
    for key in metadata
        .as_object()
        .expect("metadata object")
        .keys()
        .cloned()
        .collect::<Vec<_>>()
    {
        if let Some(explicit) = value.get(&key) {
            metadata[&key] = explicit.clone();
            let prefix = format!("{key}.");
            result
                .sources
                .retain(|field, _| !field.starts_with(&prefix));
            result.sources.insert(key.clone(), format!("{path}/{key}"));
        }
    }
    result.metadata = serde_json::from_value(metadata.clone())
        .map_err(|e| fail(e.to_string()))?;
    result
        .metadata
        .validate()
        .map_err(|error| fail(error.to_string()))?;
    let object = value.as_object_mut().expect("declaration object");
    object.remove("metadata_from");
    for key in ["input_modalities", "tools", "reasoning", "cache", "price"] {
        object.remove(key);
    }
    if !object.contains_key("name") {
        object.insert("name".into(), object["model"].clone());
    }
    for key in [
        "context_length",
        "max_output_tokens",
        "input_modalities",
        "thinking_levels",
        "tools",
    ] {
        if !object.contains_key(key) && metadata[key] != Value::Null {
            object.insert(key.into(), metadata[key].clone());
        }
    }
    let model: ModelSettings = serde_json::from_value(value.clone())
        .map_err(|e| fail(e.to_string()))?;
    model.validate().map_err(|e| fail(e.to_string()))?;
    Ok(result)
}
