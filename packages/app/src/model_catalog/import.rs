//! 按 Pi 内置→新缓存→models.json 应用元数据白名单，零用户代码执行。
mod materialize;
mod provenance;
use super::{Discovery, read_json};
use magumu_run_controller::{Error, Result, model_catalog::ModelCatalog};
use materialize::entry;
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
    "provider",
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
    rows: Vec<ImportedRow>,
    positions: BTreeMap<(String, String), usize>,
    diagnostics: BTreeSet<String>,
    sources: Vec<PathBuf>,
    metadata_bytes: usize,
}
struct ImportedRow {
    provider: String,
    value: Value,
    source: String,
    field_sources: BTreeMap<String, String>,
}
/// 读取所有输入后统一验证；任何失败都不会覆盖已有输出。
pub fn import_pi(discovery: &Discovery) -> Result<ImportReport> {
    let mut importer = Importer {
        rows: vec![],
        positions: BTreeMap::new(),
        diagnostics: BTreeSet::new(),
        sources: vec![],
        metadata_bytes: 0,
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
        .map(entry)
        .collect::<Result<Vec<_>>>()?;
    if entries.is_empty() {
        return Err(Error::Configuration("Pi 来源没有可导入的聊天模型".into()));
    }
    Ok(ImportReport {
        catalog: ModelCatalog::new(
            entries,
            format!("pi/{}/importer-1", discovery.version),
        )?,
        sources: importer.sources,
        diagnostics: importer.diagnostics.into_iter().collect(),
    })
}
impl Importer {
    fn put(
        &mut self,
        provider: &str,
        value: &Value,
        source: &Path,
        overlay: bool,
    ) -> Result<()> {
        let object =
            value.as_object().ok_or_else(|| invalid("模型须为对象"))?;
        if value
            .get("provider")
            .is_some_and(|original| original.as_str() != Some(provider))
        {
            return Err(invalid("Pi模型原始供应商与目录身份不一致"));
        }
        if let Some(cost) = value.get("cost") {
            if !cost.is_null() && !cost.is_object() {
                return Err(invalid("Pi cost须为对象或null"));
            }
            if cost.get("currency").is_some() || cost.get("unit").is_some() {
                self.diagnostics.insert("未知报价单位，价格保留未知".into());
            }
        }
        if value
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "chat")
        {
            return Ok(());
        }
        let id = value["id"].as_str().ok_or_else(|| invalid("模型缺少id"))?;
        if !magumu_run_controller::model_catalog::valid_provider_id(provider) {
            return Err(invalid("Pi供应商身份无效"));
        }
        magumu_run_controller::model_catalog::split_reference(&format!(
            "{provider}/{id}"
        ))?;
        let mut clean = serde_json::Map::new();
        if value
            .get("cost")
            .is_some_and(|cost| cost.get("tiers").is_some())
        {
            self.diagnostics
                .insert("阶梯报价未映射，价格保留未知".into());
        }
        for (key, value) in object {
            if FIELDS.contains(&key.as_str()) {
                clean.insert(key.clone(), value.clone());
            } else {
                self.diagnostics
                    .insert(format!("跳过未映射字段 {}", label(key)));
            }
        }
        let bytes = serde_json::to_vec(&clean)?.len();
        self.metadata_bytes += bytes;
        if bytes > 65536 || self.metadata_bytes > 16 * 1024 * 1024 {
            return Err(invalid("Pi元数据单条超过64KiB或累计超过16MiB"));
        }
        let key = (provider.to_owned(), id.to_owned());
        let source = source.display().to_string();
        let field_sources = provenance::fields(value, &source);
        if let Some(position) = self.positions.get(&key) {
            let prior = &mut self.rows[*position];
            if overlay {
                if value.get("cost") == Some(&Value::Null) {
                    prior
                        .field_sources
                        .retain(|field, _| !field.starts_with("price."));
                }
                merge(&mut prior.value, Value::Object(clean));
                prior.source = source;
                prior.field_sources.extend(field_sources);
            } else {
                prior.value = Value::Object(clean);
                prior.source = source;
                prior.field_sources = field_sources;
            }
        } else {
            if self.rows.len() >= 20000 {
                return Err(invalid("Pi目录模型条数超过20000"));
            }
            self.positions.insert(key, self.rows.len());
            self.rows.push(ImportedRow {
                provider: provider.into(),
                value: Value::Object(clean),
                source,
                field_sources,
            });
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
        if files.len() > 256 {
            return Err(invalid("Pi manifest文件数超过256"));
        }
        for (name, digest) in files {
            if Path::new(name).components().count() != 1
                || !name.ends_with(".json")
                || name.starts_with('.')
            {
                return Err(invalid("manifest 含越界路径"));
            }
            let file = path.join(name);
            let (value, actual) = super::read_json_with_digest(&file)?;
            if digest.as_str() != Some(actual.as_str()) {
                return Err(invalid("Pi 纯数据摘要失配"));
            }
            self.sources.push(file.clone());
            let groups =
                value.as_object().ok_or_else(|| invalid("目录须为对象"))?;
            let provider = name.trim_end_matches(".json");
            for models in groups.values() {
                for model in models
                    .as_object()
                    .ok_or_else(|| invalid("API目录须为对象"))?
                    .values()
                {
                    self.put(provider, model, &file, false)?;
                }
            }
        }
        Ok(())
    }
    fn flat(
        &mut self,
        value: &Value,
        provider: Option<&str>,
        path: &Path,
    ) -> Result<()> {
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
            self.put(provider, model, path, false)?;
        }
        Ok(())
    }
    fn cache(&mut self, path: &Path, generated: Option<&str>) -> Result<()> {
        let value = read_json(path)?;
        let generated = generated
            .map(|stamp| {
                time::OffsetDateTime::parse(
                    stamp,
                    &time::format_description::well_known::Rfc3339,
                )
                .map(|time| time.unix_timestamp_nanos() / 1_000_000)
                .map_err(|_| invalid("Pi generatedAt无效"))
            })
            .transpose()?;
        for (provider, cache) in
            value.as_object().ok_or_else(|| invalid("Pi缓存须为对象"))?
        {
            let models = cache["models"]
                .as_array()
                .ok_or_else(|| invalid("Pi缓存models须为数组"))?;
            let models = models
                .iter()
                .filter(|model| model["provider"].as_str() == Some(provider))
                .cloned()
                .collect::<Vec<_>>();
            if models.len() != cache["models"].as_array().unwrap().len() {
                self.diagnostics
                    .insert("跳过供应商身份不匹配的缓存模型".into());
            }
            // Pi 1.5.2保存的是个人化完整列表；空列表才回到内置目录。
            if provider == "openrouter" {
                if models.is_empty() {
                    continue;
                }
                self.remove_provider(provider);
            } else if generated.is_some_and(|generated| {
                cache["lastModified"]
                    .as_i64()
                    .is_none_or(|stamp| i128::from(stamp) <= generated)
            }) {
                self.diagnostics
                    .insert(format!("跳过较旧缓存 {}", label(provider)));
                continue;
            }
            self.flat(&Value::Array(models), Some(provider), path)?;
        }
        self.sources.push(path.into());
        Ok(())
    }
    fn remove_provider(&mut self, provider: &str) {
        self.rows.retain(|row| row.provider != provider);
        self.positions.clear();
        for (index, row) in self.rows.iter().enumerate() {
            let id = row.value["id"].as_str().expect("validated model id");
            self.positions
                .insert((row.provider.clone(), id.into()), index);
        }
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
                    if !self
                        .positions
                        .contains_key(&(provider.clone(), id.clone()))
                    {
                        self.diagnostics.insert(format!(
                            "覆盖目标缺失 {}/{}",
                            label(provider),
                            label(id)
                        ));
                        continue;
                    }
                    let mut model = fields.clone();
                    model
                        .as_object_mut()
                        .ok_or_else(|| invalid("覆盖须为对象"))?
                        .insert("id".into(), id.clone().into());
                    self.put(provider, &model, path, true)?;
                }
            }
            for key in settings
                .as_object()
                .ok_or_else(|| invalid("Provider须为对象"))?
                .keys()
            {
                if !matches!(key.as_str(), "models" | "modelOverrides") {
                    self.diagnostics
                        .insert(format!("跳过Provider字段 {}", label(key)));
                }
            }
        }
        Ok(())
    }
}
fn merge(prior: &mut Value, overlay: Value) {
    if let (Some(prior), Value::Object(overlay)) =
        (prior.as_object_mut(), overlay)
    {
        for (key, value) in overlay {
            if key == "cost"
                && prior.get(&key).is_some_and(Value::is_object)
                && value.is_object()
            {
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
fn label(value: &str) -> String {
    value
        .chars()
        .take(128)
        .collect::<String>()
        .escape_debug()
        .to_string()
}
