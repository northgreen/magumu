//! 严格配置分层与来源追踪，最终 Config 是运行时启动的唯一输入
//!
//! 每层依赖受信文件读取与 Config 校验；路径先按声明文件解析，再合并
//! 只合并已出现的键；数组整体替换，null 保留给严格类型检查
use super::{SourceError, SourceErrorKind, SourceResult, UserDirectories, files::read_text};
use next_agent::Config;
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
    /// CLI 未指定路径时采用的 NEXT_AGENTS_CONFIG 值
    pub environment: Option<PathBuf>,
    /// 全局配置来源目录；不在加载过程中创建目录
    pub directories: UserDirectories,
    /// 自动模式下寻找 .next-agents/config.json 的项目根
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
    /// 已通过 version2 严格校验并载入角色提示词的配置
    pub config: Config,
    /// 按加载顺序记录的内置、显式或自动探测来源
    pub sources: Vec<ConfigSource>,
    /// JSON Pointer 到胜出来源文件，值永不包含配置正文或密钥。
    pub winners: BTreeMap<String, PathBuf>,
}
impl ConfigSnapshot {
    /// 返回无网络、无文件读取的内置演示配置及对应来源
    pub fn demo() -> Self {
        let config = Config::demo();
        let value = serde_json::to_value(&config).expect("demo serializes");
        let mut winners = BTreeMap::new();
        record_winners(&value, "", Path::new("<builtin>"), &mut winners);
        Self {
            config,
            winners,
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
pub fn load_config(selection: &ConfigSelection) -> SourceResult<ConfigSnapshot> {
    let mut state = ConfigSnapshot::demo();
    let explicit = selection
        .explicit
        .as_ref()
        .or(selection.environment.as_ref());
    let mut merged = serde_json::to_value(Config::demo()).expect("demo serializes");
    if let Some(path) = explicit {
        let base = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        merged = load_layer(path, base, &mut state)?;
    } else {
        apply_optional(
            &selection.directories.config.join("config.json"),
            &selection.directories.config,
            &mut merged,
            &mut state,
        )?;
        let path = selection.project.join(".next-agents/config.json");
        if selection.project_trusted {
            apply_optional(&path, &selection.project, &mut merged, &mut state)?;
        } else {
            state.sources.push(ConfigSource {
                logical_path: path.clone(),
                path,
                status: "untrusted".into(),
                digest: String::new(),
                trusted_root: selection.project.clone(),
            });
        }
    }
    state.config = decode(&merged, Path::new("effective-config"))?;
    load_prompts(&mut state)?;
    Ok(state)
}
fn apply_optional(
    path: &Path,
    root: &Path,
    merged: &mut Value,
    state: &mut ConfigSnapshot,
) -> SourceResult<()> {
    let layer = match load_layer(path, root, state) {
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
    merge(&mut candidate, layer);
    let shape: Config = serde_json::from_value(candidate.clone())
        .map_err(|_| SourceError::new(SourceErrorKind::InvalidConfig, path))?;
    if shape.version != 2 {
        return Err(SourceError::new(SourceErrorKind::InvalidConfig, path));
    }
    *merged = candidate;
    Ok(())
}
fn load_layer(path: &Path, root: &Path, state: &mut ConfigSnapshot) -> SourceResult<Value> {
    let (text, canonical) = read_text(path, root)?;
    let mut layer = Config::parse_document(&text)
        .map_err(|_| SourceError::new(SourceErrorKind::InvalidJson, path))?;
    if !layer.is_object() {
        return Err(SourceError::new(SourceErrorKind::InvalidConfig, path));
    }
    let base = canonical.parent().expect("file has parent");
    resolve_paths(&mut layer, base)?;
    record_winners(&layer, "", &canonical, &mut state.winners);
    state.sources.push(ConfigSource {
        path: canonical,
        logical_path: path.into(),
        status: "loaded".into(),
        digest: digest(text.as_bytes()),
        trusted_root: root.into(),
    });
    Ok(layer)
}
fn decode(value: &Value, path: &Path) -> SourceResult<Config> {
    Config::parse(&value.to_string())
        .map_err(|_| SourceError::new(SourceErrorKind::InvalidConfig, path))
}
fn resolve_paths(layer: &mut Value, base: &Path) -> SourceResult<()> {
    for (array, field) in [("roles", "system_prompt_file"), ("components", "path")] {
        let Some(entries) = layer.get_mut(array).and_then(Value::as_array_mut) else {
            continue;
        };
        for entry in entries {
            if let Some(path) = entry.get_mut(field)
                && let Some(text) = path.as_str()
                && Path::new(text).is_relative()
            {
                let resolved = base.join(text);
                let resolved = resolved
                    .to_str()
                    .ok_or_else(|| SourceError::new(SourceErrorKind::InvalidEncoding, base))?;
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
                return Err(SourceError::new(SourceErrorKind::InvalidConfig, path));
            }
            role.system_prompt = text;
        }
    }
    Ok(())
}
fn merge(base: &mut Value, layer: Value) {
    merge_field(base, layer, "");
}
fn merge_field(base: &mut Value, layer: Value, path: &str) {
    // 高亮assignment是不可分的声明；Style→Link不能遗留旧颜色或效果。
    if path.starts_with("/theme/overrides/groups/") {
        *base = layer;
        return;
    }
    if let (Some(base), Some(layer)) = (base.as_object_mut(), layer.as_object()) {
        for (key, value) in layer {
            merge_field(
                base.entry(key.clone()).or_insert(Value::Null),
                value.clone(),
                &format!("{path}/{key}"),
            );
        }
    } else {
        *base = layer;
    }
}
fn record_winners(value: &Value, key: &str, path: &Path, winners: &mut BTreeMap<String, PathBuf>) {
    if key.starts_with("/theme/overrides/groups/") {
        winners.insert(key.into(), path.into());
        return;
    }
    // 数组整体替换，来源图也将整个数组视为一个值。
    if let Some(object) = value.as_object() {
        for (name, value) in object {
            let name = name.replace('~', "~0").replace('/', "~1");
            record_winners(value, &format!("{key}/{name}"), path, winners);
        }
    } else {
        winners.insert(key.into(), path.into());
    }
}
pub(super) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}
