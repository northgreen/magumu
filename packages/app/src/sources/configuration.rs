//! 严格配置分层与来源追踪；先发现组件声明，再校验并构造启动 DTO
//!
//! 每层依赖受信文件读取与 Config 校验；路径先按声明文件解析，再合并
//! 只合并已出现的键；数组整体替换，null 保留给严格类型检查
use super::{
    SourceError, SourceErrorKind, SourceResult, UserDirectories,
    files::{read_raw_text, read_text},
};
use crate::configuration::Config;
use crate::configuration::discovery;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
/// 宿主明确选择的配置文件、目录与项目批准；项目正文不能自授信任
pub struct ConfigSelection {
    /// CLI 优先于环境；显式选择后不再读取隐式文件。
    pub explicit: Option<PathBuf>,
    /// CLI 未指定路径时采用的 MAGUMU_CONFIG 值
    pub environment: Option<PathBuf>,
    /// 全局配置来源目录；不在加载过程中创建目录
    pub directories: UserDirectories,
    /// 自动模式下寻找 .magumu/config.jsonc 或 config.json 的项目根
    pub project: PathBuf,
    /// 是否允许读取项目配置，由可信 CLI 决定
    pub project_trusted: bool,
}
#[derive(Clone, Debug)]
/// 一层配置的身份与读取状态；不保存配置值
pub struct ConfigSource {
    /// 已加载时为规范路径，否则保留探测路径
    pub path: PathBuf,
    /// 用户选择或自动发现的原始路径
    pub logical_path: PathBuf,
    /// builtin、loaded、missing 或 untrusted
    pub status: String,
    /// 源文件字节的 SHA-256；未读取时为空
    pub digest: String,
    /// 文件及其提示词路径必须留在此宿主批准边界内
    pub trusted_root: PathBuf,
}
#[derive(Clone, Debug)]
/// 启动时冻结的有效配置及覆盖来源；重载指令不会修改它
pub struct ConfigSnapshot {
    /// 来源合成后的配置正文，不含加载提示词后的运行时扩展，供同一Schema校验。
    pub document: Value,
    /// 已通过当前声明严格校验并载入角色提示词的配置
    pub config: Config,
    /// 按加载顺序记录的内置、显式或自动探测来源
    pub sources: Vec<ConfigSource>,
    /// JSON Pointer 到胜出来源文件，值永不包含配置正文或密钥。
    pub winners: BTreeMap<String, PathBuf>,
    documents: BTreeMap<PathBuf, composition_config::ParsedDocument>,
}
impl ConfigSnapshot {
    /// 返回无网络、无文件读取的内置演示配置及对应来源
    pub fn demo() -> Self {
        let config = Config::demo();
        let value = serde_json::to_value(&config).expect("demo serializes");
        let mut winners = BTreeMap::new();
        record_winners(
            &value,
            "",
            Path::new("<builtin>"),
            &mut winners,
            builtin_merge_policy(),
        );
        Self {
            document: value.clone(),
            config,
            winners,
            documents: BTreeMap::new(),
            sources: vec![ConfigSource {
                path: PathBuf::from("<builtin>"),
                logical_path: PathBuf::from("<builtin>"),
                status: "builtin".into(),
                digest: digest(value.to_string().as_bytes()),
                trusted_root: PathBuf::new(),
            }],
        }
    }
}
/// 按 CLI、环境或自动分层选择读取配置，返回完整冻结快照
///
/// 显式选择不叠加全局/项目文件；自动模式忽略缺失层并记录未信任层
/// 重复键、未知字段、版本、路径边界或提示词读取失败返回 SourceError
pub fn load_config(
    selection: &ConfigSelection,
) -> SourceResult<ConfigSnapshot> {
    let _compilation = composition_config::CompilationScope::enter();
    let mut state = ConfigSnapshot::demo();
    let merge_policy = builtin_merge_policy();
    let explicit = selection
        .explicit
        .as_ref()
        .or(selection.environment.as_ref());
    let mut merged =
        serde_json::to_value(Config::demo()).expect("demo serializes");
    if let Some(path) = explicit {
        let base = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        merged = load_layer(path, base, &mut state, merge_policy)?;
    } else {
        apply_optional(
            &super::selection::standard(
                &selection.directories.config,
                "config",
            )?,
            &selection.directories.config,
            &mut merged,
            &mut state,
            merge_policy,
        )?;
        if selection.project_trusted {
            let path = super::selection::standard(
                &selection.project.join(".magumu"),
                "config",
            )?;
            apply_optional(
                &path,
                &selection.project,
                &mut merged,
                &mut state,
                merge_policy,
            )?;
        } else {
            let path = selection.project.join(".magumu/config.jsonc");
            state.sources.push(ConfigSource {
                logical_path: path.clone(),
                path,
                status: "untrusted".into(),
                digest: String::new(),
                trusted_root: selection.project.clone(),
            });
        }
    }
    validate_document(&merged, true, &state)?;
    state.document = merged.clone();
    state.config = decode(&merged, &state)?;
    load_prompts(&mut state)?;
    // 原始解析树只在启动校验期间用于诊断，冻结快照仅保留有效文档。
    state.documents.clear();
    Ok(state)
}
fn apply_optional(
    path: &Path,
    root: &Path,
    merged: &mut Value,
    state: &mut ConfigSnapshot,
    policy: &composition_config::MergePolicy,
) -> SourceResult<()> {
    let layer = match load_layer(path, root, state, policy) {
        Ok(layer) => layer,
        Err(error) if error.kind == SourceErrorKind::Missing => {
            state.sources.push(ConfigSource {
                path: path.into(),
                logical_path: path.into(),
                status: "missing".into(),
                digest: String::new(),
                trusted_root: root.into(),
            });
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    // 每层做结构检查，禁止覆盖掩盖未知字段或非法 null；跨字段约束在最终合成后检查。
    let mut candidate = merged.clone();
    policy.merge(&mut candidate, layer);
    validate_document(&candidate, false, state)?;
    let _: Config =
        serde_json::from_value(discovery::startup_document(&candidate))
            .map_err(|_| {
                source_failure(state, "", "typed configuration decode failed")
            })?;
    *merged = candidate;
    Ok(())
}
fn load_layer(
    path: &Path,
    root: &Path,
    state: &mut ConfigSnapshot,
    policy: &composition_config::MergePolicy,
) -> SourceResult<Value> {
    let (text, canonical) = read_raw_text(path, root)?;
    let parsed =
        composition_config::ParsedDocument::parse(&text).map_err(|error| {
            SourceError::document(SourceErrorKind::InvalidJson, path, error)
        })?;
    let mut layer = parsed.value().clone();
    if !layer.is_object() {
        return Err(SourceError::document(
            SourceErrorKind::InvalidConfig,
            path,
            parsed.error("", "configuration must be an object"),
        ));
    }
    if layer.get("version").is_some() {
        return Err(SourceError::document(
            SourceErrorKind::RemovedConfigVersion,
            path,
            parsed.error("/version", "请删除配置根字段 version"),
        ));
    }
    if let Some(index) = layer
        .get("providers")
        .and_then(Value::as_array)
        .and_then(|providers| {
            providers
                .iter()
                .position(|provider| provider.get("adapter_version").is_some())
        })
    {
        return Err(SourceError::document(
            SourceErrorKind::RemovedAdapterVersion,
            path,
            parsed.error(
                &format!("/providers/{index}/adapter_version"),
                "请删除Provider字段 adapter_version",
            ),
        ));
    }
    if let Some(reference) = layer.get("$schema") {
        crate::configuration::schema_reference::parse(reference).map_err(
            |error| {
                SourceError::document(
                    SourceErrorKind::InvalidConfig,
                    path,
                    parsed.error("/$schema", error),
                )
            },
        )?;
    }
    let base = canonical.parent().expect("file has parent");
    resolve_paths(&mut layer, base)?;
    record_winners(&layer, "", &canonical, &mut state.winners, policy);
    state.sources.push(ConfigSource {
        path: canonical.clone(),
        logical_path: path.into(),
        status: "loaded".into(),
        digest: digest(text.as_bytes()),
        trusted_root: root.into(),
    });
    state.documents.insert(canonical, parsed);
    Ok(layer)
}
fn decode(value: &Value, state: &ConfigSnapshot) -> SourceResult<Config> {
    Config::from_document(discovery::startup_document(value)).map_err(|_| {
        source_failure(state, "", "typed configuration validation failed")
    })
}
fn source_failure(
    state: &ConfigSnapshot,
    pointer: &str,
    reason: &str,
) -> SourceError {
    if let Some(source) = state
        .sources
        .iter()
        .rev()
        .find(|source| source.status == "loaded")
        && let Some(document) = state.documents.get(&source.path)
    {
        return SourceError::document(
            SourceErrorKind::InvalidConfig,
            &source.path,
            document.error(pointer, reason),
        );
    }
    SourceError::new(SourceErrorKind::InvalidConfig, Path::new("<builtin>"))
}
fn validate_document(
    value: &Value,
    final_layer: bool,
    state: &ConfigSnapshot,
) -> SourceResult<()> {
    let catalog = discovery::catalog(value).map_err(|_| {
        source_failure(state, "", "configuration discovery failed")
    })?;
    let definition = if final_layer {
        catalog.compile()
    } else {
        catalog.compile_layer()
    }
    .map_err(|_| source_failure(state, "", "schema compilation failed"))?;
    definition.validate(value).map_err(|error| {
        let mut pointer = error.pointer.as_str();
        loop {
            if let Some(source) = state.winners.get(pointer)
                && let Some(document) = state.documents.get(source)
            {
                return SourceError::document(
                    SourceErrorKind::InvalidConfig,
                    source,
                    document.error(&error.pointer, error.constraint),
                );
            }
            let Some((parent, _)) = pointer.rsplit_once('/') else {
                break;
            };
            pointer = parent;
        }
        source_failure(state, &error.pointer, &error.constraint)
    })
}

pub(crate) fn resolve_paths(
    layer: &mut Value,
    base: &Path,
) -> SourceResult<()> {
    // 原始资源路径须先满足所有者声明，禁止展开将空串伪装成父目录。
    if let Some(localization) = layer.get("localization") {
        composition_config::Definition::typed::<magumu_i18n::Settings>(
            "localization",
        )
        .and_then(|definition| definition.compile())
        .and_then(|definition| definition.validate(localization))
        .map_err(|_| SourceError::new(SourceErrorKind::InvalidConfig, base))?;
    }
    if let Some(providers) =
        layer.get_mut("providers").and_then(Value::as_array_mut)
    {
        for provider in providers {
            if let Some(models) =
                provider.get_mut("models").and_then(Value::as_array_mut)
            {
                for model in models {
                    if let Some(path) = model.get_mut("prompt_file")
                        && let Some(text) = path.as_str()
                        && Path::new(text).is_relative()
                    {
                        let resolved = base.join(text);
                        *path = Value::from(resolved.to_str().ok_or_else(
                            || {
                                SourceError::new(
                                    SourceErrorKind::InvalidEncoding,
                                    base,
                                )
                            },
                        )?);
                    }
                }
            }
        }
    }
    if let Some(paths) = layer
        .pointer_mut("/skills/paths")
        .and_then(Value::as_array_mut)
    {
        for path in paths {
            if let Some(text) = path.as_str()
                && Path::new(text).is_relative()
            {
                if text.is_empty() {
                    return Err(SourceError::new(
                        SourceErrorKind::InvalidConfig,
                        base,
                    ));
                }
                let resolved =
                    std::path::absolute(base.join(text)).map_err(|_| {
                        SourceError::new(SourceErrorKind::InvalidScope, base)
                    })?;
                *path = Value::from(resolved.to_str().ok_or_else(|| {
                    SourceError::new(SourceErrorKind::InvalidEncoding, base)
                })?);
            }
        }
    }
    for (array, field) in [
        ("/roles", "system_prompt_file"),
        ("/components", "path"),
        ("/catalogs", "path"),
        ("/localization/resources", "path"),
    ] {
        let Some(entries) =
            layer.pointer_mut(array).and_then(Value::as_array_mut)
        else {
            continue;
        };
        for entry in entries {
            if let Some(path) = entry.get_mut(field)
                && let Some(text) = path.as_str()
                && Path::new(text).is_relative()
            {
                let resolved = base.join(text);
                let resolved = resolved.to_str().ok_or_else(|| {
                    SourceError::new(SourceErrorKind::InvalidEncoding, base)
                })?;
                *path = Value::from(resolved);
            }
        }
    }
    Ok(())
}
fn load_prompts(state: &mut ConfigSnapshot) -> SourceResult<()> {
    let role_source = state.winners.get("/roles");
    let source = state.sources.iter().find(|s| Some(&s.path) == role_source);
    for role in &mut state.config.roles {
        if let Some(path) = &role.system_prompt_file {
            let root = source
                .map(|s| s.trusted_root.as_path())
                .unwrap_or(Path::new("."));
            let (text, _) = read_text(path, root)?;
            if text.trim().is_empty() {
                return Err(SourceError::new(
                    SourceErrorKind::InvalidConfig,
                    path,
                ));
            }
            role.system_prompt = text;
        }
    }
    Ok(())
}
fn record_winners(
    value: &Value,
    key: &str,
    path: &Path,
    winners: &mut BTreeMap<String, PathBuf>,
    policy: &composition_config::MergePolicy,
) {
    if policy.is_atomic(key) {
        winners.insert(key.into(), path.into());
        return;
    }
    // 数组整体替换，来源图也将整个数组视为一个值。
    if let Some(object) = value.as_object() {
        for (name, value) in object {
            let name = name.replace('~', "~0").replace('/', "~1");
            record_winners(
                value,
                &format!("{key}/{name}"),
                path,
                winners,
                policy,
            );
        }
    } else {
        winners.insert(key.into(), path.into());
    }
}
pub(super) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

fn builtin_merge_policy() -> &'static composition_config::MergePolicy {
    static POLICY: std::sync::OnceLock<composition_config::MergePolicy> =
        std::sync::OnceLock::new();
    POLICY.get_or_init(|| {
        crate::configuration::Catalog::builtin()
            .and_then(|catalog| catalog.compile())
            .expect("内置Schema必须通过注册门禁")
            .merge_policy()
    })
}

#[cfg(test)]
#[path = "configuration_provider_tests.rs"]
mod provider_schema_regressions;
