//! 按 Pi 内置→新缓存→models.json 应用元数据白名单，零用户代码执行。
use super::{Discovery, read_json};
use next_agent::{
    Error, Result,
    model_catalog::{Entry, Metadata, ModelCatalog, Price},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// 可检查的来源顺序与未映射字段，绝不包含来源字段值。
pub struct ImportReport {
    /// 自包含发布候选。
    pub catalog: ModelCatalog,
    /// 实际采用的来源顺序。
    pub sources: Vec<PathBuf>,
    /// 只记录字段名、跳过原因和冲突身份。
    pub diagnostics: Vec<String>,
}
const FIELDS: &[&str] = &[
    "id",
    "name",
    "contextWindow",
    "maxTokens",
    "input",
    "reasoning",
    "tools",
    "cache",
    "cost",
    "type",
];
struct Importer {
    rows: Vec<(String, Value, String)>,
    positions: BTreeMap<(String, String), usize>,
    diagnostics: BTreeSet<String>,
    sources: Vec<PathBuf>,
}
/// 读取所有输入后统一验证；任何失败都不会覆盖已有输出。
pub fn import_pi(discovery: &Discovery) -> Result<ImportReport> {
    let mut importer = Importer {
        rows: vec![],
        positions: BTreeMap::new(),
        diagnostics: BTreeSet::new(),
        sources: vec![],
    };
    if let Some(path) = &discovery.builtin {
        importer.builtin(path)?;
    }
    if let Some(path) = &discovery.cache {
        importer.cache(path, discovery.generated_at.as_deref())?;
    }
    if let Some(path) = &discovery.custom {
        importer.custom(path)?;
    }
    let entries = importer
        .rows
        .into_iter()
        .map(|(provider, value, source)| entry(provider, value, source))
        .collect::<Result<Vec<_>>>()?;
    if entries.is_empty() {
        return Err(Error::Configuration("Pi 来源没有可导入的聊天模型".into()));
    }
    Ok(ImportReport {
        catalog: ModelCatalog::new(entries, format!("pi/{}/importer-1", discovery.version))?,
        sources: importer.sources,
        diagnostics: importer.diagnostics.into_iter().collect(),
    })
}
impl Importer {
    fn put(&mut self, provider: &str, value: &Value, source: &Path) -> Result<()> {
        let object = value.as_object().ok_or_else(|| invalid("模型须为对象"))?;
        if value
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "chat")
        {
            return Ok(());
        }
        let id = value["id"].as_str().ok_or_else(|| invalid("模型缺少id"))?;
        next_agent::model_catalog::split_reference(&format!("{provider}/{id}"))?;
        let mut clean = serde_json::Map::new();
        for (key, value) in object {
            if FIELDS.contains(&key.as_str()) {
                clean.insert(key.clone(), value.clone());
            } else {
                self.diagnostics.insert(format!("跳过未映射字段 {key}"));
            }
        }
        let key = (provider.to_owned(), id.to_owned());
        let source = source.display().to_string();
        if let Some(position) = self.positions.get(&key) {
            let (_, prior, prior_source) = &mut self.rows[*position];
            merge(prior, Value::Object(clean));
            *prior_source = source;
        } else {
            self.positions.insert(key, self.rows.len());
            self.rows
                .push((provider.into(), Value::Object(clean), source));
        }
        Ok(())
    }
    fn builtin(&mut self, path: &Path) -> Result<()> {
        if path.is_file() {
            let value = read_json(path)?;
            self.sources.push(path.into());
            if value.get("providers").is_some() {
                return self.custom_value(&value, path);
            }
            return self.flat(&value, None, path);
        }
        let manifest = read_json(&path.join(".manifest.json"))?;
        let files = manifest["files"]
            .as_object()
            .ok_or_else(|| invalid("manifest.files 缺失"))?;
        if manifest["schemaVersion"] != 6 {
            return Err(invalid("Pi 纯数据 manifest 仅支持schemaVersion6"));
        }
        for (name, digest) in files {
            if Path::new(name).components().count() != 1
                || !name.ends_with(".json")
                || name.starts_with('.')
            {
                return Err(invalid("manifest 含越界路径"));
            }
            let file = path.join(name);
            let value = read_json(&file)?;
            use sha2::{Digest, Sha256};
            let bytes = std::fs::read(&file)?;
            if digest.as_str() != Some(format!("{:x}", Sha256::digest(bytes)).as_str()) {
                return Err(invalid("Pi 纯数据摘要失配"));
            }
            self.sources.push(file.clone());
            let groups = value.as_object().ok_or_else(|| invalid("目录须为对象"))?;
            let provider = name.trim_end_matches(".json");
            for models in groups.values() {
                for model in models
                    .as_object()
                    .ok_or_else(|| invalid("API目录须为对象"))?
                    .values()
                {
                    self.put(provider, model, &file)?;
                }
            }
        }
        Ok(())
    }
    fn flat(&mut self, value: &Value, provider: Option<&str>, path: &Path) -> Result<()> {
        let entries: Vec<&Value> = if let Some(array) = value.as_array() {
            array.iter().collect()
        } else if let Some(models) = value.get("models") {
            return self.flat(models, provider, path);
        } else if value.get("id").is_some() {
            vec![value]
        } else {
            value
                .as_object()
                .ok_or_else(|| invalid("目录形状无效"))?
                .values()
                .collect()
        };
        for model in entries {
            let provider = provider
                .or_else(|| model["provider"].as_str())
                .ok_or_else(|| invalid("纯数据模型缺少provider"))?;
            self.put(provider, model, path)?;
        }
        Ok(())
    }
    fn cache(&mut self, path: &Path, generated: Option<&str>) -> Result<()> {
        let value = read_json(path)?;
        let generated = generated
            .map(|stamp| {
                time::OffsetDateTime::parse(stamp, &time::format_description::well_known::Rfc3339)
                    .map(|time| time.unix_timestamp_nanos() / 1_000_000)
                    .map_err(|_| invalid("Pi generatedAt无效"))
            })
            .transpose()?;
        for (provider, cache) in value.as_object().ok_or_else(|| invalid("Pi缓存须为对象"))? {
            if generated.is_some_and(|generated| {
                cache["lastModified"]
                    .as_i64()
                    .is_none_or(|stamp| i128::from(stamp) <= generated)
            }) {
                self.diagnostics.insert(format!("跳过较旧缓存 {provider}"));
                continue;
            }
            self.flat(&cache["models"], Some(provider), path)?;
        }
        self.sources.push(path.into());
        Ok(())
    }
    fn custom(&mut self, path: &Path) -> Result<()> {
        self.sources.push(path.into());
        self.custom_value(&read_json(path)?, path)
    }
    fn custom_value(&mut self, value: &Value, path: &Path) -> Result<()> {
        let providers = value["providers"]
            .as_object()
            .ok_or_else(|| invalid("models.json providers须为对象"))?;
        for (provider, settings) in providers {
            if let Some(models) = settings.get("models") {
                self.flat(models, Some(provider), path)?;
            }
            if let Some(overrides) = settings.get("modelOverrides") {
                for (id, fields) in overrides
                    .as_object()
                    .ok_or_else(|| invalid("modelOverrides须为对象"))?
                {
                    if !self.positions.contains_key(&(provider.clone(), id.clone())) {
                        self.diagnostics
                            .insert(format!("覆盖目标缺失 {provider}/{id}"));
                        continue;
                    }
                    let mut model = fields.clone();
                    model
                        .as_object_mut()
                        .ok_or_else(|| invalid("覆盖须为对象"))?
                        .insert("id".into(), id.clone().into());
                    self.put(provider, &model, path)?;
                }
            }
            for key in settings
                .as_object()
                .ok_or_else(|| invalid("Provider须为对象"))?
                .keys()
            {
                if !matches!(key.as_str(), "models" | "modelOverrides") {
                    self.diagnostics.insert(format!("跳过Provider字段 {key}"));
                }
            }
        }
        Ok(())
    }
}
fn merge(prior: &mut Value, overlay: Value) {
    if let (Some(prior), Value::Object(overlay)) = (prior.as_object_mut(), overlay) {
        for (key, value) in overlay {
            if key == "cost" && prior.get(&key).is_some_and(Value::is_object) && value.is_object() {
                merge(prior.get_mut(&key).unwrap(), value);
            } else {
                prior.insert(key, value);
            }
        }
    }
}
fn invalid(message: &str) -> Error {
    Error::Configuration(message.into())
}
fn entry(provider: String, value: Value, source: String) -> Result<Entry> {
    let number = |key: &str| -> Result<Option<usize>> {
        match value.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| invalid("Pi token容量须为整数")),
        }
    };
    let cost = value.get("cost");
    // 阶梯计费不能压扁为固定报价；缺失和复杂报价均保留未知。
    let price = cost
        .filter(|cost| cost.is_object() && cost.get("tiers").is_none())
        .map(|cost| -> Result<Price> {
            let price = |key| -> Result<Option<f64>> {
                cost.get(key)
                    .filter(|v| !v.is_null())
                    .map(|v| v.as_f64().ok_or_else(|| invalid("Pi价格须为数字")))
                    .transpose()
            };
            Ok(Price {
                input_usd_per_million: price("input")?,
                output_usd_per_million: price("output")?,
                cache_read_usd_per_million: price("cacheRead")?,
                cache_write_usd_per_million: price("cacheWrite")?,
            })
        })
        .transpose()?;
    Ok(Entry {
        provider,
        model: value["id"]
            .as_str()
            .ok_or_else(|| invalid("id缺失"))?
            .into(),
        name: value["name"].as_str().map(str::to_owned),
        source,
        metadata: Metadata {
            context_length: number("contextWindow")?,
            max_output_tokens: number("maxTokens")?,
            input_modalities: value
                .get("input")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?,
            reasoning: value
                .get("reasoning")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?,
            tools: value
                .get("tools")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?,
            cache: value
                .get("cache")
                .map(|v| serde_json::from_value(v.clone()))
                .transpose()?,
            price,
        },
    })
}
